//! The screen's render: the field to talk, and under it the map with the panel
//! beside it, or in one column with the panel first when both don't fit
//! (`gentle_core::command_center::panel_beside`).

use std::rc::Rc;

use gentle_core::command_center::{
    OWN_WORDS, PANEL_WIDTH, SessionEntry, SessionState, Site, Subagents, one_line, panel_beside,
    subagents_listed, totals, waited, without_marks,
};
use gentle_core::resources::Kind;
use gentle_core::tools::TodoTask;
use gpui_kit::assets::IconName;
use gpui_kit::base::A11yDisabledExt as _;
use gpui_kit::component::input::{IndentInline, OutdentInline, Textarea};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use pi_rpc::UiAnswer;
use pi_rpc::desktop_rpc::SessionQuestionContext;

use super::map::{
    count_words, entry_words, fold_icon, fold_label, number_badge, state_words, tasks_done,
    unreached,
};
use super::{
    CONTEXT, Chosen, CommandCenter, CommandCenterEvent, KEYS, LINE_MOST, Note, Part, Place,
    Recipient, Standing, Talk,
};
use crate::features::browser::popover_open;
use crate::features::files::FileDrag;
use crate::features::remote;
use crate::features::session::attach_view::{Remove, attach_strip, attach_token, drop_veil};
use crate::features::session::command_center::{
    Did, Loaded, Needs, QuestionContext, QuestionKind, QuestionOption, SessionQuestion,
    SessionSubagent, SubagentState, checkbox_box, checkbox_option,
};
use crate::features::session::message::Attached;
use crate::features::session::{SessionView, now_ms, prose, voice_confirm_card};
use crate::features::workspace::{OpenWorkspaces, SessionKey, keyed_menu_item};
use crate::shared::button::ActionButton;
use crate::shared::{language, ui};

/// What the menu of who gets the message is called among the open ones
/// ([`popover_open`]).
pub const TARGET_MENU: &str = "command-center-target";
/// The same, the one of where a new session goes.
pub const NEW_MENU: &str = "command-center-new";
/// The same, the picker of the chosen session's profile.
pub const PROFILE_MENU: &str = "command-center-profile";

/// The lines shown at first of what a session last said, and the most letters
/// drawn and read out, more than they hold: the rest shows when asked for.
const SAID_LINES: usize = 12;
pub(super) const SAID_MOST: usize = 2000;

/// The letters shown at first of each thing the agent told about its question,
/// about two lines: with the five of them, the options are still in sight.
const ABOUT_MOST: usize = 96;

/// The most lines shown of a text that isn't what a session says: why it
/// failed, or what a subagent was asked. Its tab has it all.
const FAILURE_LINES: usize = 6;

/// How many sessions that failed, or finished, the panel lists at first.
const NEWS_MOST: usize = 3;

/// The room between the panel's line and what it says, px at 100 %.
pub(super) const PANEL_PAD: f32 = 12.;

/// The room on the panel's right, inside its line, for its scrollbar, px at
/// 100 %.
pub(super) const PANEL_RIGHT: f32 = 14.;

/// The line under the field, px at 100 %: as high as its buttons.
const LINE: f32 = 24.;

/// Its width at least, px at 100 %, for the longest count of a state: with less
/// beside the button that starts a new session, it goes under it.
const LINE_LEAST: f32 = 140.;

/// The field's width at most while it is alone, px at 100 %. Over the panel
/// it is as wide as what is under it.
const TALK_MAX_WIDTH: f32 = 760.;

/// Around the screen's parts and between them, px at 100 %.
pub(super) const GAP: f32 = 16.;

/// The tasks of a long list shown around the one under way.
const TASKS_MOST: usize = 7;
const RESOURCES_MOST: usize = 5;

/// The subagents of a long list shown at first.
const SUBAGENTS_MOST: usize = 5;

/// The most letters of a subagent's task in that menu.
const MENU_TASK_MOST: usize = 40;

/// The height at most of the menu of sessions, px at 100 %.
const MENU_MAX_HEIGHT: f32 = 360.;

/// How many sessions wait for the user, in words.
pub fn needs_you_text(count: usize, cx: &App) -> String {
    match count {
        0 => language::text(cx, "command_center.needs_you.none"),
        1 => language::text(cx, "command_center.needs_you.one"),
        _ => language::text(cx, "command_center.needs_you.many").replace("{}", &count.to_string()),
    }
}

/// A text a screen reader finds as `role`.
pub(super) fn text(
    id: impl Into<ElementId>,
    role: Role,
    text: impl Into<SharedString>,
) -> Stateful<Div> {
    let text = text.into();
    div()
        .id(id)
        .role(role)
        .aria_label(text.clone())
        .min_w_0()
        .child(text)
}

pub(super) fn heading(id: &'static str, words: impl Into<SharedString>) -> Stateful<Div> {
    text(id, Role::Heading, words)
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(ui::fg())
}

pub(super) fn quiet(id: &'static str, words: impl Into<SharedString>) -> Stateful<Div> {
    text(id, Role::Paragraph, words)
        .text_xs()
        .text_color(ui::muted())
}

/// The machine and the workspace a session runs in.
pub(super) fn place(entry: &SessionEntry<SessionKey>) -> String {
    match &entry.machine {
        Some(machine) => format!("{} · {}", machine.name, entry.workspace.name),
        None => entry.workspace.name.clone(),
    }
}

/// How long the session of `entry` waits for an answer, when that is known.
pub(super) fn waits(entry: &SessionEntry<SessionKey>, cx: &App) -> Option<String> {
    let (count, unit) = waited(now_ms(), entry.since?)?;
    Some(language::text(cx, unit).replace("{}", &count.to_string()))
}

/// A line of `color` around what has the keyboard, inside its border:
/// outside, it would show through what has no surface of its own.
fn ring(color: Hsla) -> Vec<BoxShadow> {
    vec![BoxShadow {
        color,
        offset: point(px(0.), px(0.)),
        blur_radius: px(0.),
        spread_radius: px(1.),
        inset: true,
    }]
}

/// The tiles of what goes with a message, as over a session's composer.
fn strip(of: &Attached, remove: Option<Remove>, cx: &App) -> Option<Div> {
    attach_strip((&of.images, &of.files, &of.pasted), remove, cx)
}

/// A button Tab reaches, with a line around it that is seen at a glance.
pub(super) fn reached(button: ActionButton) -> ActionButton {
    ui::tab_stop(button).focus_visible(focused)
}

fn focused(on: StyleRefinement) -> StyleRefinement {
    on.border_color(ui::petal()).shadow(ring(ui::petal()))
}

/// The main button of its group, which is `petal` itself.
fn main_button(id: &'static str, label: String) -> ActionButton {
    dressed(button(id, label).primary(), true)
}

/// A button reached with Tab, as this screen's are; `main`, its group's.
fn dressed(button: ActionButton, main: bool) -> ActionButton {
    let button = reached(button);
    match main {
        true => button.focus_visible(|on| on.border_color(ui::fg()).shadow(ring(ui::fg()))),
        false => button,
    }
}

pub(super) fn button(id: &'static str, label: String) -> ActionButton {
    reached(ActionButton::new(id).small())
        .debug_selector(move || id.into())
        .label(label)
}

impl Render for CommandCenter {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.take_back(window, cx);
        self.follow_own_words(window, cx);
        self.follow_answered(window, cx);
        self.read_told(cx);
        self.note_keyboard(window, cx);
        self.follow_time(cx);
        self.follow_motion(window, cx);
        self.follow_welcome(window, cx);
        self.follow_profile(window, cx);
        self.drawn = self.on_screen();
        let available = self.available(window);
        let beside = panel_beside(available.width) && !self.sessions.is_empty();
        let focused = window.focused(cx);
        if *self.in_sight.borrow() != focused {
            self.in_sight.take();
        }
        // As over a session: only while the drag is live.
        self.drop_over &= cx.has_active_drag();
        let veil = self.drop_over.then(|| drop_veil(cx));
        let first = self.beside.is_none();
        self.keep_reading(beside);
        let welcomes = self.draws_welcome(cx);
        self.bare_drawn = self.bare() && !welcomes;
        // The map isn't there to go up in the welcome.
        let up = match self.bare() {
            true => None,
            false => self.going_up(available.width - 2. * GAP, cx),
        };
        let card = self.render_box(up.map_or(0., |(under, _)| under), window, cx);
        let screen = v_flex()
            .id("command-center")
            .key_context(CONTEXT)
            .debug_selector(|| "command-center".into())
            .role(Role::Group)
            .aria_label(language::text(cx, "command_center.name"))
            .relative()
            .size_full()
            .min_w_0()
            .min_h_0()
            .capture_any_mouse_down(
                cx.listener(|this, event, _, cx| this.on_mouse_press(event, cx)),
            )
            .capture_key_down(
                cx.listener(|this, event, window, cx| this.on_key_press(event, window, cx)),
            )
            .on_key_down(cx.listener(Self::on_key))
            .on_action(cx.listener(Self::on_toggle_voice))
            // The whole screen takes them, as a session's tab does.
            .on_drag_move::<ExternalPaths>(cx.listener(
                |this, event: &DragMoveEvent<ExternalPaths>, _, cx| {
                    this.follow_file_drag(event.bounds.contains(&event.event.position), cx);
                },
            ))
            .on_drag_move::<FileDrag>(cx.listener(
                |this, event: &DragMoveEvent<FileDrag>, _, cx| {
                    this.follow_file_drag(event.bounds.contains(&event.event.position), cx);
                },
            ))
            .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                this.attach_paths(paths.paths().to_vec(), window, cx);
            }))
            .on_drop(cx.listener(|this, drag: &FileDrag, window, cx| {
                this.attach_paths(vec![drag.path.clone()], window, cx);
            }))
            // Tab indents in a field of several lines: here it goes on.
            .capture_action(cx.listener(|_, _: &IndentInline, window, cx| {
                window.focus_next(cx);
                cx.stop_propagation();
            }))
            .capture_action(cx.listener(|_, _: &OutdentInline, window, cx| {
                window.focus_prev(cx);
                cx.stop_propagation();
            }))
            .child(self.measure(first, cx));
        if welcomes {
            let talk = self.render_welcome(card, available, cx);
            return screen
                .child(self.render_page(v_flex().w_full().p_4().child(talk)))
                .children(veil);
        }
        let talk = self.render_talk(card, window, cx);
        if self.bare() {
            let talk = talk.max_w(rems(TALK_MAX_WIDTH / 16.)).mx_auto();
            let talk = talk.opacity(self.leaving(cx).unwrap_or(1.));
            return screen
                .child(v_flex().size_full().justify_center().p_4().child(talk))
                .children(veil);
        }
        // From the welcome all of it goes up, with the box as wide as it was.
        let (talk, screen) = match up {
            Some((under, wide)) => (
                talk.max_w(rems(wide / 16.)).mx_auto(),
                screen.top(rems(under / 16.)),
            ),
            None => (talk, screen),
        };
        let panel = self.render_panel(cx);
        let loads = self.follow_load(window, cx);
        let latest = self.render_latest(cx);
        if beside {
            self.map_at.set(None);
            let width = available.width - PANEL_WIDTH - 3. * GAP;
            let map = self.render_map(width, None, window, cx);
            // The map says first what is told now.
            let panel = panel.children(self.render_noted(window, cx));
            return screen
                .gap_4()
                .p_4()
                .child(talk)
                .child(
                    h_flex()
                        .flex_1()
                        .min_h_0()
                        .items_stretch()
                        .gap_4()
                        .child(map)
                        .child(
                            div()
                                .relative()
                                .flex_none()
                                .w(rems(PANEL_WIDTH / 16.))
                                .min_h_0()
                                .child(
                                    div()
                                        .id("command-center-side")
                                        .size_full()
                                        .overflow_y_scroll()
                                        .track_scroll(&self.panel_scroll)
                                        .child(panel),
                                )
                                .vertical_scrollbar(&self.panel_scroll),
                        ),
                )
                // It has the room over it.
                .children(latest.map(|latest| div().flex_none().mt(rems(-1.)).child(latest)))
                .children(veil);
        }
        let width = available.width - 2. * GAP;
        let map = (!self.sessions.is_empty()).then(|| {
            let map = self.render_map(width, Some(available.height), window, cx);
            let map = map.relative();
            map.child(self.hold_map(loads, window, cx))
        });
        let column = v_flex().w_full().gap_4().p_4();
        screen
            .child(self.render_page(column.child(talk).child(panel).children(map)))
            .children(latest.map(|latest| div().flex_none().px_4().child(latest)))
            .children(veil)
    }
}

impl CommandCenter {
    /// The only `column`, which scrolls whole.
    fn render_page(&self, column: Div) -> impl IntoElement + use<> {
        div()
            .relative()
            .flex_1()
            .min_h_0()
            .child(
                div()
                    .id("command-center-page")
                    .size_full()
                    .overflow_y_scroll()
                    .track_scroll(&self.page)
                    .child(column),
            )
            .vertical_scrollbar(&self.page)
    }

    /// The panel goes beside the map, or over it in the only column: it is as
    /// far under the field in both, so what is read of it stays in sight with
    /// the same scroll.
    fn keep_reading(&mut self, beside: bool) {
        match self.beside.replace(beside) {
            Some(true) if !beside => self.page.set_offset(self.panel_scroll.offset()),
            Some(false) if beside => self.panel_scroll.set_offset(self.page.offset()),
            _ => {}
        }
    }

    /// The screen's size in px at 100 %: as measured last frame, or the
    /// window's on the first one.
    fn available(&self, window: &Window) -> Size<f32> {
        match self.size.get() {
            measured if measured.width > 0. => measured,
            _ => at_100(window.viewport_size(), window),
        }
    }

    /// Records the screen's size and redraws when it changes, so a resize,
    /// the sidebars or the interface size reach the layout. The `first` frame
    /// since the screen shows used the size it had when it was left: nothing
    /// was read in that layout.
    fn measure(&self, first: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let (size, top) = (self.size.clone(), self.screen_top.clone());
        let view = cx.entity().downgrade();
        canvas(
            move |bounds, window, cx| {
                top.set(bounds.top());
                let (measured, was) = (at_100(bounds.size, window), size.get());
                let changed = |a: f32, b: f32| (a - b).abs() >= 0.5;
                if changed(measured.width, was.width) || changed(measured.height, was.height) {
                    size.set(measured);
                    let _ = view.update(cx, |this, cx| {
                        if first {
                            this.beside = None;
                        }
                        cx.notify()
                    });
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full()
    }

    /// Brings in sight the `part` of the panel, or of the only column, that got
    /// the keyboard: `focus` is its own, or of what holds it.
    pub(super) fn follows<E: ParentElement + Styled>(
        &self,
        part: E,
        focus: &FocusHandle,
        cx: &mut Context<Self>,
    ) -> E {
        let (page, side) = (self.page.clone(), self.panel_scroll.clone());
        let (focus, last) = (focus.clone(), self.in_sight.clone());
        let map_at = self.map_at.clone();
        let welcomes = self.welcome.is_some();
        let view = cx.entity().downgrade();
        let follow = canvas(
            move |bounds, window, cx| {
                let keys = window.last_input_was_keyboard();
                if !keys || last.borrow().is_some() || !focus.contains_focused(window, cx) {
                    return;
                }
                *last.borrow_mut() = window.focused(cx);
                // The map is measured in the only column.
                let column = welcomes || map_at.get().is_some();
                let scroll = if column { page } else { side };
                let (seen, at) = (scroll.bounds(), scroll.offset());
                let bounds = bounds.dilate(rems(GAP / 2. / 16.).to_pixels(window.rem_size()));
                let y = at.y.min(at.y + seen.bottom() - bounds.bottom());
                let y = y.max(at.y + seen.top() - bounds.top()).min(px(0.));
                if (y - at.y).abs() >= px(0.5) {
                    scroll.set_offset(point(at.x, y));
                    let _ = view.update(cx, |_, cx| cx.notify());
                }
            },
            |_, _, _, _| {},
        );
        part.relative()
            .child(follow.absolute().top_0().left_0().size_full())
    }

    /// A `part` of the panel that holds buttons, brought in sight with them.
    pub(super) fn part(&self, of: Part, part: Div, cx: &mut Context<Self>) -> Div {
        let focus = &self.part_focus[of as usize];
        self.follows(part.track_focus(focus), focus, cx)
    }

    /// In the only column, keeps the map under the pointer, or with the
    /// keyboard, where it is when what is over it takes more room, or less. Not
    /// while the chosen session `loads`: the user is on what they write.
    fn hold_map(&self, loads: bool, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (page, was) = (self.page.clone(), self.map_at.clone());
        let focus = self.map.focus.clone();
        let rests = self.map.pointer_rests(window);
        let view = cx.entity().downgrade();
        canvas(
            move |bounds, window, cx| {
                // In the column, whatever it is scrolled to.
                let scrolled = page.offset().y;
                let at = Bounds::new(bounds.origin - point(px(0.), scrolled), bounds.size);
                let Some(was) = was.replace(Some(at)) else {
                    return;
                };
                let pointer = window.mouse_position() - point(px(0.), scrolled);
                let moved = at.top() - was.top();
                let looked_at = (was.contains(&pointer) && !rests) || focus.is_focused(window);
                if moved.abs() >= px(0.5) && looked_at && !loads {
                    page.set_offset(point(px(0.), scrolled - moved));
                    let _ = view.update(cx, |_, cx| cx.notify());
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full()
    }

    /// Whether some of the panel is in sight: in the only column the map comes
    /// right after it, and may be all there is to see.
    pub(super) fn panel_in_sight(&self, window: &Window) -> bool {
        self.map_at.get().is_none_or(|map| {
            let bottom = map.top() - rems(GAP / 16.).to_pixels(window.rem_size());
            bottom + self.page.offset().y > self.page.bounds().top()
        })
    }

    /// The field, who gets what is written and what sends it. `under` is how
    /// far the screen is under its place.
    fn render_box(&mut self, under: f32, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let welcomes = self.draws_welcome(cx);
        let hint = self.message_hint(cx);
        let shown = match welcomes {
            true => language::text(cx, "command_center.welcome.placeholder"),
            false => hint.clone(),
        };
        if shown != self.hint {
            self.hint = shown.clone();
            self.message
                .update(cx, |input, cx| input.set_placeholder(shown, window, cx));
        }
        let send = match self.answering() {
            Some(_) => "command_center.answer",
            None => "command_center.send",
        };
        // The panel offers to send the words as a message instead.
        let gone = self.answering().is_some() && matches!(self.standing(cx), Standing::Gone);
        let weak = cx.entity().downgrade();
        let field = div()
            .debug_selector(|| "command-center-message".into())
            .min_w_0()
            .child(
                Textarea::new(&self.message)
                    .appearance(false)
                    .token(|token, _, _| attach_token(token))
                    .on_paste(move |item, window, cx| {
                        weak.update(cx, |this, cx| this.paste(item, window, cx))
                            .unwrap_or(false)
                    })
                    .aria_label(hint),
            );
        let ends = h_flex()
            .flex_none()
            .gap_2()
            .child(div().flex_none().child(self.render_attach(cx)))
            .child(div().flex_none().child(self.render_voice(cx)))
            .child(
                main_button("command-center-send", language::text(cx, send))
                    .disabled(gone)
                    .on_click(cx.listener(|this, _, window, cx| this.send(window, cx))),
            );
        let (field, foot) = if welcomes {
            let place = div().min_w_0().max_w_full();
            let foot = h_flex()
                .flex_wrap()
                .gap_1()
                .child(place.child(self.render_place(window, cx)))
                .children(self.render_model(cx))
                .child(ends.ml_auto());
            (self.room_to_write(field, cx), foot)
        } else {
            let foot = h_flex()
                .gap_2()
                .child(
                    h_flex()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        // As wide as its name, which yields.
                        .child(div().min_w_0().child(self.render_target(window, cx))),
                )
                .child(ends);
            (field, foot)
        };
        let inside = v_flex()
            .min_w_0()
            .gap_2()
            .children(self.render_attached(cx))
            .child(field)
            .child(foot.min_w_0());
        let card = self
            .follows(ui::card(), &self.message.read(cx).focus_handle(cx), cx)
            .debug_selector(|| "command-center-box".into())
            .min_w_0()
            .p_2()
            .when(self.message_focused(window, cx), |card| {
                card.border_color(ui::petal())
            })
            .child(self.note_box(under));
        match welcomes {
            true => self.born(card, cx).child(self.inside(inside, cx)),
            false => card.child(inside),
        }
    }

    /// `card`, the field, under the question of the day when there is nothing
    /// else to look at. The line under them has always its room, beside the
    /// button that starts a new session: it says what was sent, else what the
    /// sessions do.
    fn render_talk(&mut self, card: Div, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let question = language::text(cx, "command_center.question");
        v_flex()
            .debug_selector(|| "command-center-talk".into())
            .flex_none()
            .w_full()
            .min_w_0()
            .gap_2()
            .when(self.bare(), |talk| {
                talk.child(heading("command-center-question", question).text_xl())
            })
            .child(card)
            .children(self.render_install(cx))
            .child(
                h_flex()
                    .min_w_0()
                    .flex_wrap()
                    .gap_x_3()
                    .gap_y_1()
                    .child(div().flex_none().child(self.render_new(window, cx)))
                    .child(
                        self.render_line(window, cx)
                            .flex_1()
                            .min_w(rems(LINE_LEAST / 16.)),
                    ),
            )
            .children(self.render_returned(cx))
    }

    /// The tiles of what goes with the message.
    fn render_attached(&self, cx: &mut Context<Self>) -> Option<Div> {
        let weak = cx.entity().downgrade();
        let remove: Remove = Rc::new(move |tile, window, cx| {
            let _ = weak.update(cx, |this, cx| this.detach(tile, window, cx));
        });
        strip(&self.attached, Some(remove), cx)
    }

    /// The button that attaches, as a session's composer has it.
    fn render_attach(&self, cx: &mut Context<Self>) -> ActionButton {
        reached(ActionButton::new("attach").ghost().small())
            .icon(Icon::new(IconName::Paperclip))
            .tooltip(language::text(cx, "session.composer.attach_tooltip"))
            .debug_selector(|| "command-center-attach".into())
            .on_click(cx.listener(|this, _, window, cx| this.pick(window, cx)))
    }

    /// The button that dictates, as a session's composer has it; disabled,
    /// saying why, while no session can lend its voice.
    fn render_voice(&self, cx: &mut Context<Self>) -> AnyElement {
        let weak = cx.entity().downgrade();
        let toggle = move |window: &mut Window, cx: &mut App| {
            let _ = weak.update(cx, |this, cx| this.toggle_voice(window, cx));
        };
        let lender = self.lender(cx);
        let button = lender.map(|agent| {
            let agent = agent.read(cx);
            agent.voice_button("session.voice.tooltip", dressed, toggle, cx)
        });
        let why = match button {
            Ok(Some(button)) => return button,
            Ok(None) => "command_center.voice.none",
            Err(why) => why,
        };
        ActionButton::new("voice")
            .small()
            .rounded_full()
            .icon(Icon::new(IconName::Mic))
            .large_icon()
            .tooltip(language::text(cx, why))
            .disabled(true)
            .debug_selector(|| "voice-button".into())
            .into_any_element()
    }

    /// Asks before the voice model is installed, as a session does.
    pub(super) fn render_install(&self, cx: &mut Context<Self>) -> Option<Div> {
        let lender = self.lender(cx).ok()?;
        if !lender.read(cx).lent_voice_confirms() {
            return None;
        }
        let weak = cx.entity().downgrade();
        let answer = move |install: bool, window: &mut Window, cx: &mut App| {
            let _ = weak.update(cx, |this, cx| this.answer_install(install, window, cx));
        };
        let card = voice_confirm_card(dressed, Rc::new(answer), cx);
        Some(div().max_w(rems(TALK_MAX_WIDTH / 16.)).child(card))
    }

    /// What was sent and didn't arrive while the user wrote something else.
    pub(super) fn render_returned(&self, cx: &mut Context<Self>) -> Vec<Stateful<Div>> {
        let rows = self.returned.iter().enumerate().map(|(ix, back)| {
            let whose = match &back.to {
                Some(to) => self.whose(to),
                None => language::text(cx, "command_center.new_session"),
            };
            let says = format!("{whose}: {}", back.why);
            let wrote = one_line(&back.message.summary(), LINE_MOST);
            h_flex()
                .id(("command-center-returned", ix))
                .role(Role::Status)
                .aria_label(format!("{says} {wrote}"))
                .min_w_0()
                .gap_2()
                .text_xs()
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .child(div().text_color(ui::warning()).child(says))
                        .child(div().truncate().child(wrote))
                        .children(strip(&back.message.attached, None, cx).map(|it| it.py_2())),
                )
                .children(back.open.clone().map(|key| {
                    let id = "command-center-returned-open";
                    self.open_button(id, key, cx).xsmall()
                }))
                .child(
                    reached(ActionButton::new(("command-center-put-back", ix)).xsmall())
                        .debug_selector(|| "command-center-put-back".into())
                        .label(language::text(cx, "command_center.put_back"))
                        .on_click(
                            cx.listener(move |this, _, window, cx| this.put_back(ix, window, cx)),
                        ),
                )
        });
        rows.collect()
    }

    fn render_line(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        let line = v_flex().min_w_0().min_h(rems(LINE / 16.)).justify_center();
        if let Some(note) = &self.note {
            return line.child(self.render_note(note, cx));
        }
        // Chosen with the keys, which stay where they are.
        let keys = window.last_input_was_keyboard() && !self.writing(window, cx);
        if let Some(to) = self.target().filter(|_| keys) {
            let how = language::text(cx, "command_center.type_to");
            let how = how.replace("{}", &self.title(&to));
            return line.child(quiet("command-center-type-to", how).truncate());
        }
        let (away, known): (Vec<_>, Vec<_>) = self.sessions.iter().partition(|it| unreached(it));
        let known = totals(known).into_iter();
        let mut counts: Vec<_> = known.map(|(state, count)| (state, count, false)).collect();
        if !away.is_empty() {
            counts.push((SessionState::Unopened, away.len(), true));
        }
        let counts = counts.into_iter();
        let says: Vec<_> = counts
            .map(|(state, count, far)| (count, count_words(count, state, far, cx).0))
            .collect();
        let heard: Vec<_> = says.iter().map(|(_, says)| says.as_str()).collect();
        let height = rems(LINE / 16.);
        // What doesn't fit whole goes to the next line, which isn't seen.
        line.child(
            h_flex()
                .id("command-center-totals")
                .debug_selector(|| "command-center-totals".into())
                .role(Role::Paragraph)
                .aria_label(heard.join(" · "))
                .min_w_0()
                .h(height)
                .overflow_hidden()
                .flex_wrap()
                .text_sm()
                .text_color(ui::muted())
                .children(says.into_iter().enumerate().map(|(ix, (count, says))| {
                    let strong = HighlightStyle {
                        color: Some(ui::fg()),
                        font_weight: Some(FontWeight::SEMIBOLD),
                        ..Default::default()
                    };
                    let before = if ix > 0 { " · " } else { "" };
                    let number = before.len()..before.len() + count.to_string().len();
                    let says = StyledText::new(format!("{before}{says}"));
                    h_flex()
                        .debug_selector(move || format!("command-center-total-{ix}"))
                        .flex_none()
                        .h(height)
                        .max_w_full()
                        .whitespace_nowrap()
                        .child(says.with_highlights([(number, strong)]))
                })),
        )
    }

    /// Who gets what is written: a new session, any of the open ones, or one
    /// of them about one of its subagents.
    fn render_target(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let shown = match (self.recipient(), self.new_in()) {
            (Some(to), _) => self.whose(&to),
            (None, Some(site)) => self.new_in_words(site, cx),
            (None, None) => language::text(cx, "command_center.new_session"),
        };
        let height = rems(MENU_MAX_HEIGHT / 16.).to_pixels(window.rem_size());
        let who = language::text(cx, "command_center.target");
        reached(ActionButton::new("command-center-target").small())
            .debug_selector(|| "command-center-target".into())
            .aria_description(who)
            .max_w_full()
            .min_w_0()
            .overflow_hidden()
            .dropdown_caret(true)
            .label(shown)
            .dropdown_menu(menu_of(
                cx.entity().downgrade(),
                height,
                Self::choices,
                Self::choose_in_menu,
            ))
            // A web page beside the screen would draw over it.
            .on_open_change(|open, window, cx| popover_open(TARGET_MENU, *open, window, cx))
    }

    /// Where the welcome works: a menu of the places, or the folder to choose
    /// when there is none.
    fn render_place(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let shown = match self.new_in() {
            None => language::text(cx, "command_center.welcome.in_none"),
            Some(site) => {
                let says = match self.is_machine(site) {
                    true => "command_center.welcome.on",
                    false => "command_center.welcome.in",
                };
                language::text(cx, says).replace("{}", &site.name)
            }
        };
        let place = button("command-center-target", shown)
            .ghost()
            .text_color(ui::fg())
            .aria_description(language::text(cx, "command_center.target"))
            .max_w_full()
            .min_w_0()
            .overflow_hidden()
            .dropdown_caret(true);
        if self.workspaces.is_empty() {
            let asks = cx.listener(|this, _, _, cx| {
                if this.pressed() {
                    cx.emit(CommandCenterEvent::Folder);
                }
            });
            return place.on_click(asks).into_any_element();
        }
        place
            .dropdown_menu(self.menu_of_places(window, cx))
            .on_open_change(|open, window, cx| popover_open(TARGET_MENU, *open, window, cx))
            .into_any_element()
    }

    /// The places a new session can go to, and a last row that goes to the
    /// workspaces' panel, for one that isn't there.
    fn menu_of_places(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static + use<>
    {
        let height = rems(MENU_MAX_HEIGHT / 16.).to_pixels(window.rem_size());
        let view = cx.entity().downgrade();
        let places = menu_of(view.clone(), height, Self::places, Self::start_new);
        move |menu, window, cx| {
            let view = view.clone();
            let another = language::text(cx, "command_center.new_session_elsewhere");
            places(menu, window, cx).separator().item(
                keyed_menu_item(another.clone(), &OpenWorkspaces)
                    .accessibility_label(another)
                    .on_click(move |_, window, cx| {
                        let _ = view.update(cx, |this, cx| this.another_place(window, cx));
                    }),
            )
        }
    }

    /// Starts a new session with what is written: it asks where. The message
    /// creates it.
    fn render_new(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        button(NEW_MENU, language::text(cx, "command_center.new_session"))
            .icon(Icon::new(IconName::Plus))
            .dropdown_menu(self.menu_of_places(window, cx))
            .on_open_change(|open, window, cx| popover_open(NEW_MENU, *open, window, cx))
    }

    /// The workspaces' panel, over this screen, which stays as it is.
    fn another_place(&mut self, window: &Window, cx: &mut Context<Self>) {
        // It was on the menu, not on the map under it.
        self.map.left_at = Some(window.mouse_position());
        cx.emit(CommandCenterEvent::Workspaces);
    }

    /// `choice`, taken from a menu, gets what is written.
    fn choose_in_menu(&mut self, choice: &Choice, window: &mut Window, cx: &mut Context<Self>) {
        // It was on the menu, not on the map under it.
        self.map.left_at = Some(window.mouse_position());
        match &choice.new_in {
            Some(id) => self.choose_new_in(id.clone(), window, cx),
            None => self.choose_to(choice.to.clone(), window, cx),
        }
        self.focus_message(window, cx);
    }

    /// The same for one of [`Self::places`], with the message in sight.
    fn start_new(&mut self, place: &Choice, window: &mut Window, cx: &mut Context<Self>) {
        self.choose_in_menu(place, window, cx);
        self.page.set_offset(Point::default());
        self.map_at.set(None);
    }

    /// Where a new session can go: the shown workspace, each of the others and
    /// each machine in reach.
    fn places(&self, cx: &App) -> Vec<Choice> {
        let nobody = self.chosen.is_none();
        let into = self.new_in().map(|site| &site.id);
        let new = |shown: bool, ix: usize, site: &Site| Choice {
            chosen: nobody && into == Some(&site.id),
            to: None,
            new_in: (!shown).then(|| site.id.clone()),
            name: self.new_in_words(site, cx),
            selector: match shown {
                true => "command-center-target-new".into(),
                false => format!("command-center-target-new-{ix}"),
            },
        };
        let mut choices: Vec<_> = match self.workspaces.get(self.workspace) {
            Some(site) => vec![new(true, self.workspace, site)],
            None => vec![Choice {
                chosen: nobody,
                to: None,
                new_in: None,
                name: language::text(cx, "command_center.new_session"),
                selector: "command-center-target-new".into(),
            }],
        };
        let others = self.workspaces.iter().enumerate();
        let others = others.filter(|(ix, _)| *ix != self.workspace);
        choices.extend(others.map(|(ix, site)| new(false, ix, site)));
        let machines = self.machines.iter().enumerate();
        let machines = machines.filter(|(_, site)| !remote::out_of_reach(&site.id, cx));
        choices.extend(machines.map(|(ix, site)| Choice {
            selector: format!("command-center-target-new-on-{ix}"),
            ..new(false, ix, site)
        }));
        choices
    }

    /// Who can get what is written: a new session in each of its places, and
    /// the open ones.
    fn choices(&self, cx: &App) -> Vec<Choice> {
        let now = self.recipient();
        let chosen =
            |to: Option<&Recipient>| now.as_ref().map(Recipient::id) == to.map(Recipient::id);
        let mut choices = self.places(cx);
        for (ix, entry) in self.sessions.iter().enumerate() {
            let to = Recipient {
                talk: self.talk(&entry.key, cx),
                subagent: None,
            };
            choices.push(Choice {
                chosen: chosen(Some(&to)),
                to: Some(to),
                new_in: None,
                name: format!("{} · {}", entry.title, place(entry)),
                selector: format!("command-center-target-{ix}"),
            });
            let agent = self.agent(&entry.key);
            let subagents = agent.map(|agent| agent.read(cx).subagents());
            for (n, subagent) in subagents.into_iter().flatten().enumerate() {
                let task = subagent.label.as_deref();
                let task = task.map(|task| format!(" · {}", one_line(task, MENU_TASK_MOST)));
                let name = format!("    ↳ {}{}", subagent.name, task.unwrap_or_default());
                let to = Recipient {
                    talk: self.talk(&entry.key, cx),
                    subagent: Some(subagent),
                };
                choices.push(Choice {
                    chosen: chosen(Some(&to)),
                    to: Some(to),
                    new_in: None,
                    name,
                    selector: format!("command-center-target-{ix}-{n}"),
                });
            }
        }
        choices
    }

    /// A new session in the workspace, or on the machine, `site`, in words.
    fn new_in_words(&self, site: &Site, cx: &App) -> String {
        let says = match self.is_machine(site) {
            true => "command_center.new_session_on",
            false => "command_center.new_session_in",
        };
        language::text(cx, says).replace("{}", &site.name)
    }

    /// What came of the last message or answer.
    pub(super) fn render_note(&self, note: &Note, cx: &mut Context<Self>) -> Div {
        let (id, open_id) = ("command-center-sent", "command-center-sent-open");
        let color = if note.refused {
            ui::warning()
        } else {
            ui::success()
        };
        // As long as it does: it may be answered while the note is there.
        let to = note.to.as_ref().and_then(|key| self.entry(key));
        let asks = to.is_some_and(|entry| entry.state == SessionState::NeedsYou);
        let said = text(id, Role::Status, note.text.clone()).text_color(color);
        h_flex()
            .min_w_0()
            .gap_2()
            .text_xs()
            // Why it wasn't sent is read whole; that it was moves nothing.
            .map(|row| match note.refused {
                true => row.flex_wrap().child(said),
                false => row.child(said.truncate()),
            })
            .children(
                note.open
                    .clone()
                    .map(|key| self.open_button(open_id, key, cx).xsmall()),
            )
            .children(note.later.clone().map(|key| {
                let undo = language::text(cx, "command_center.undo");
                button("command-center-undo", undo).xsmall().on_click(
                    cx.listener(move |this, _, window, cx| this.undo_later(&key, window, cx)),
                )
            }))
            .when(asks, |row| {
                let waits = language::text(cx, "command_center.still_waits");
                let answer = language::text(cx, "command_center.answer");
                let waits = status("command-center-sent-waits", waits);
                row.child(waits.when(!note.refused, |waits| waits.truncate()))
                    .child(
                        button("command-center-sent-answer", answer)
                            .xsmall()
                            .on_click(
                                cx.listener(|this, _, window, cx| this.go_to_question(window, cx)),
                            ),
                    )
            })
    }

    fn open_button(
        &self,
        id: &'static str,
        key: SessionKey,
        cx: &mut Context<Self>,
    ) -> ActionButton {
        button(id, language::text(cx, "command_center.open"))
            .icon(Icon::new(IconName::ExternalLink))
            .on_click(cx.listener(move |this, _, _, cx| {
                if this.pressed() {
                    cx.emit(CommandCenterEvent::Open(key.clone()));
                }
            }))
    }

    /// Loads the session `key` behind this screen; while it does, it says so.
    fn load_button(&self, key: SessionKey, loading: bool, cx: &mut Context<Self>) -> ActionButton {
        let label = match loading {
            true => "command_center.loading",
            false => "command_center.load",
        };
        button("command-center-load", language::text(cx, label))
            .icon(Icon::new(IconName::Download))
            .loading(loading)
            // Pressed with the mouse, whatever has the keyboard keeps it.
            .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
            .on_click(cx.listener(move |this, _, _, cx| {
                if this.pressed() {
                    cx.emit(CommandCenterEvent::OpenBehind(key.clone(), None));
                }
            }))
    }

    /// Closes the session `key`: not one out of reach, nor one that can't
    /// close alone, nor while one of its subagents is the chosen one.
    fn close_button(&self, key: &SessionKey, cx: &mut Context<Self>) -> Option<ActionButton> {
        let shares = match key {
            SessionKey::Saved { tab, .. } => self.shared_tabs.contains(tab),
            _ => false,
        };
        // Off the list, its machine can't be told.
        let removed = self.agent(key).is_some_and(|agent| {
            let machines = remote::get(cx).map_or(&[][..], |state| state.machines());
            let mut machines = machines.iter();
            let at = agent.read(cx).remote_session();
            at.is_some_and(|at| machines.all(|known| known.saved.fingerprint != at.machine))
        });
        let subagent = self.recipient().is_some_and(|to| to.subagent.is_some());
        if subagent || shares || removed || self.unreached(key, cx) {
            return None;
        }
        let (label, key) = ("command_center.close_session", key.clone());
        let close = button("command-center-close-session", language::text(cx, label))
            .icon(Icon::new(IconName::X))
            .ghost()
            // As with the one that loads it: the message keeps the keyboard.
            .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
            .on_click(cx.listener(move |this, _, _, cx| {
                if this.may_act() {
                    cx.emit(CommandCenterEvent::Close(key.clone()));
                }
            }));
        Some(close)
    }

    /// What needs the user, or what the chosen session is at, in a box like
    /// the map's: a theme's backdrop doesn't get between its words.
    fn render_panel(&mut self, cx: &mut Context<Self>) -> Stateful<Div> {
        let body = match &self.chosen {
            Some(_) => self.render_context(cx),
            None => self.render_list(cx),
        };
        v_flex()
            .id("command-center-panel")
            .debug_selector(|| "command-center-panel".into())
            .role(Role::Group)
            .aria_label(language::text(cx, "command_center.context"))
            .track_focus(&self.panel_focus)
            .w_full()
            .min_w_0()
            .gap_3()
            .p(rems(PANEL_PAD / 16.))
            .pr(rems(PANEL_RIGHT / 16.))
            .rounded_xl()
            .border_1()
            .border_color(ui::border())
            .bg(ui::panel())
            .child(body)
    }

    /// The sessions that need the user, numbered, oldest first.
    fn render_list(&self, cx: &mut Context<Self>) -> Div {
        let waiting: Vec<SessionKey> = self.for_you.keys().cloned().collect();
        let count = waiting.len();
        let rows = waiting.into_iter().enumerate().filter_map(|(ix, key)| {
            let entry = self.entry(&key)?;
            let asks = self.asks(&key, cx);
            let asks = asks.map(|question| one_line(&question.shown(cx).0, LINE_MOST));
            let from = format!("{} · {}", entry.title, place(entry));
            let (first, second) = match asks {
                Some(asks) => (asks, from),
                None => (entry.title.clone(), place(entry)),
            };
            let number = ix + 1;
            let waits = waits(entry, cx);
            let mut label = format!("{first}, {second}");
            if number <= KEYS {
                label = format!("{number}. {label}");
            }
            if let Some(waits) = &waits {
                label = format!("{label}, {waits}");
            }
            Some(
                choice(("command-center-row", ix), label)
                    .debug_selector(move || format!("command-center-row-{number}"))
                    // Past nine no key opens it: only its room.
                    .child(number_badge(number).when(number > KEYS, |badge| badge.invisible()))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(div().line_clamp(2).text_ellipsis().child(first))
                            .child(
                                h_flex()
                                    .min_w_0()
                                    .gap_2()
                                    .text_xs()
                                    .text_color(ui::muted())
                                    .child(div().flex_1().min_w_0().truncate().child(second))
                                    .children(waits.map(|waits| div().flex_none().child(waits))),
                            ),
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if this.pressed() {
                            this.choose(Some(key.clone()), window, cx)
                        }
                    }))
                    .test_support(),
            )
        });
        let rows: Vec<_> = rows.collect();
        let hint = if count > 0 {
            "command_center.list.hint"
        } else {
            "command_center.list.hint_none"
        };
        // What those need isn't known: nobody says that they need nothing.
        let unknown = self.sessions.iter();
        let unknown = unknown.filter(|entry| entry.state == SessionState::Unopened);
        let unopened = unknown.clone().filter(|entry| !unreached(entry)).count();
        let title = match (count, unknown.count()) {
            (0, 1..) => language::text(cx, "command_center.needs_you.none_open"),
            _ => needs_you_text(count, cx),
        };
        let news = self.render_news(cx).into_iter();
        let news: Vec<_> = news.map(|list| self.settles(list, cx)).collect();
        v_flex()
            .min_w_0()
            .gap_2()
            .child(self.enters(0, heading("command-center-needs-you", title), cx))
            .child(self.settles(v_flex().children(rows), cx))
            .when(unopened > 0, |list| {
                let say = match unopened {
                    1 => language::text(cx, "command_center.unopened.one"),
                    _ => language::text(cx, "command_center.unopened.many")
                        .replace("{}", &unopened.to_string()),
                };
                list.child(self.enters(1, quiet("command-center-not-opened", say), cx))
            })
            .children(news)
            .child(
                self.enters(
                    2,
                    quiet("command-center-hint", language::text(cx, hint))
                        .debug_selector(|| "command-center-hint".into()),
                    cx,
                ),
            )
    }

    /// The sessions that failed, with why, and the ones that finished and
    /// weren't seen yet: the first ones of each, until the user asks for all.
    fn render_news(&self, cx: &mut Context<Self>) -> Vec<Div> {
        let mut drawn = 0;
        let kinds = [
            (
                SessionState::Failed,
                "command-center-failed",
                "command-center-more-failed",
            ),
            (
                SessionState::DoneUnseen,
                "command-center-finished",
                "command-center-more-finished",
            ),
        ];
        let mut lists = Vec::new();
        for (state, id, more) in kinds {
            let found = self.sessions.iter().filter(|entry| entry.state == state);
            let found: Vec<_> = found.collect();
            if found.is_empty() {
                continue;
            }
            let title = count_words(found.len(), state, false, cx).0;
            let shown = match self.all_news.contains(&state) {
                true => found.len(),
                false => found.len().min(NEWS_MOST),
            };
            let rows = found[..shown].iter().enumerate().map(|(ix, entry)| {
                let ix = drawn + ix;
                let from = format!("{} · {}", entry.title, place(entry));
                let why = entry.failure.as_ref().map(|why| one_line(why, LINE_MOST));
                let mut label = format!("{from}, {}", state_words(state, 0, false, cx).0);
                if let Some(why) = &why {
                    label = format!("{label}, {why}");
                }
                let key = entry.key.clone();
                choice(("command-center-news", ix), label)
                    .debug_selector(move || format!("command-center-news-{ix}"))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(div().truncate().child(from))
                            .children(why.map(|why| {
                                div()
                                    .truncate()
                                    .text_xs()
                                    .text_color(ui::muted())
                                    .child(why)
                            })),
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if this.pressed() {
                            this.choose(Some(key.clone()), window, cx)
                        }
                    }))
                    .test_support()
            });
            let rows: Vec<_> = rows.collect();
            let hidden = found.len() - shown;
            drawn += shown;
            let head = div()
                .id(id)
                .role(Role::Heading)
                .aria_label(title.clone())
                .child(ui::section_label(title));
            let list = v_flex().min_w_0().mt_2().child(head).children(rows);
            lists.push(list.when(hidden > 0, |list| {
                let say = language::text(cx, "command_center.news.more");
                let more = button(more, say.replace("{}", &hidden.to_string()));
                list.child(h_flex().child(more.xsmall().ghost().on_click(cx.listener(
                    move |this, _, _, cx| {
                        if this.pressed() {
                            this.all_news.push(state);
                            cx.notify();
                        }
                    },
                ))))
            }));
        }
        lists
    }

    /// What the chosen session is at, and the ways to answer it.
    fn render_context(&mut self, cx: &mut Context<Self>) -> Div {
        let Some(Chosen { to, reading, .. }) = &self.chosen else {
            return div();
        };
        let (to, reading) = (to.clone(), reading.clone());
        let talk = to.talk.clone();
        // Its place is under it.
        let entry = self.entry(&talk.key).cloned();
        let title = entry.as_ref().map(|entry| entry.title.clone());
        let (key, title) = (talk.key.clone(), title.unwrap_or_else(|| self.title(&talk)));
        let destination = self.place(&talk, cx);
        let gone = match destination {
            Place::Here => None,
            Place::Moved => Some("command_center.moved"),
            Place::Away => Some("command_center.away"),
            Place::Closed => Some("command_center.closed"),
        };
        let agent = self.agent(&key);
        // Of any link of what it says.
        let link_menu = agent.as_ref();
        let link_menu = link_menu.and_then(|agent| agent.read(cx).render_link_menu());
        if let (Some(subagent), Some(agent), None) = (&to.subagent, &agent, gone) {
            let panel = self.render_subagent(&to, subagent, agent, cx);
            return panel.children(link_menu);
        }
        let count = self.for_you.keys().count();
        let number = self.for_you.number(&key).filter(|_| gone.is_none());
        let place = entry.as_ref().map(place).unwrap_or_default();
        let failure = entry.as_ref().filter(|_| gone.is_none());
        let failure = failure.and_then(|entry| entry.failure.as_deref());
        let failure_told = failure.is_some();
        let failure = failure.map(|why| {
            let why = cut(why.trim());
            text("command-center-failure", Role::Paragraph, why)
                .text_xs()
                .line_clamp(FAILURE_LINES)
                .text_ellipsis()
        });
        let loaded = self.loaded(&key, cx);
        // Nothing is known of what it needs until it loads.
        let unknown = matches!(loaded, Loaded::No | Loaded::Loading);
        let away = self.cannot_load(&key, cx);
        // Its question already says that it needs the user, and what it does
        // isn't known while it loads, or waits to with its machine there.
        let state = entry
            .as_ref()
            .filter(|entry| gone.is_none() && entry.state != SessionState::NeedsYou)
            .filter(|entry| loaded != Loaded::Loading && (!unknown || away || !unreached(entry)))
            .map(|entry| entry_words(entry, cx));
        let mut position = match number {
            Some(number) => language::text(cx, "command_center.position")
                .replacen("{}", &number.to_string(), 1)
                .replacen("{}", &count.to_string(), 1),
            None => language::text(cx, "command_center.context"),
        };
        let waiting = entry.as_ref().filter(|_| number.is_some());
        if let Some(waits) = waiting.and_then(|entry| waits(entry, cx)) {
            position = format!("{position} · {waits}");
        }
        let back = if count > 1 {
            language::text(cx, "command_center.see_all").replace("{}", &count.to_string())
        } else {
            language::text(cx, "command_center.close")
        };
        let (head, sub) = match &reading {
            Some(question) => (question.shown(cx).0, format!("{title} · {place}")),
            None => (title, place),
        };
        let position = quiet("command-center-position", position).flex_1();
        let panel = v_flex()
            .min_w_0()
            .gap_3()
            .child(
                h_flex()
                    .min_w_0()
                    .gap_2()
                    .child(self.enters(0, position, cx))
                    .child(
                        ui::header_actions().child(
                            button("command-center-see-all", back)
                                .xsmall()
                                .ghost()
                                .on_click(cx.listener(|this, _, window, cx| {
                                    if this.pressed() {
                                        this.choose(None, window, cx)
                                    }
                                })),
                        ),
                    ),
            )
            .child(
                self.enters(1, v_flex(), cx)
                    .debug_selector(|| "command-center-head".into())
                    .min_w_0()
                    .gap_1()
                    .child(
                        heading("command-center-title", head)
                            .debug_selector(|| "command-center-title".into()),
                    )
                    .child(quiet("command-center-where", sub))
                    .children(state.map(|(words, color)| {
                        quiet("command-center-state", words).text_color(color)
                    }))
                    .children(failure),
            );
        if let Some(gone) = gone {
            let panel = panel.child(status("command-center-closed", language::text(cx, gone)));
            return panel.when(destination == Place::Closed && self.written(cx), |panel| {
                let label = language::text(cx, "command_center.reuse_draft");
                panel.child(
                    choice("command-center-reuse-draft", label.clone())
                        .debug_selector(|| "command-center-reuse-draft".into())
                        .text_sm()
                        .child(div().min_w_0().child(label))
                        .on_click(cx.listener(|this, _, window, cx| {
                            if this.pressed() {
                                this.choose(None, window, cx);
                                this.focus_message(window, cx);
                            }
                        }))
                        .test_support(),
                )
            });
        }
        if unknown && reading.is_none() && self.asks(&key, cx).is_none() {
            let loading = loaded == Loaded::Loading;
            let say = match (away, loading) {
                (true, _) => Some("command_center.away"),
                (false, false) => Some("command_center.unopened"),
                (false, true) => None,
            };
            let say = say.map(|say| status("command-center-unopened", language::text(cx, say)));
            let load = (!away).then(|| self.load_button(key.clone(), loading, cx));
            let actions = self.part(Part::Actions, h_flex(), cx);
            let close = self.close_button(&key, cx);
            return panel.children(say).child(
                actions
                    .flex_wrap()
                    .gap_2()
                    .children(load)
                    .child(self.open_button("command-center-open", key, cx))
                    .children(close),
            );
        }
        let told = reading.as_ref();
        let told = told.map(|question| self.question_context(&key, question, cx));
        let told = told.unwrap_or_default();
        let step = told.step.map(|(at, of)| {
            language::text(cx, "command_center.question_step")
                .replacen("{}", &at.to_string(), 1)
                .replacen("{}", &of.to_string(), 1)
        });
        let step = step.map(|step| self.enters(2, quiet("command-center-step", step), cx));
        let panel = panel.children(step);
        let about = self.render_about(&told.about, cx);
        let answers = self.render_answers(&talk, reading, told, cx);
        let restart = agent.as_ref().and_then(|agent| {
            let label = agent.read(cx).restart_label()?;
            Some((agent.clone(), label))
        });
        // Its question can be answered, and the rest of it is still to load.
        let load = (unknown && !away)
            .then(|| self.load_button(key.clone(), loaded == Loaded::Loading, cx));
        let close = self.close_button(&key, cx);
        let actions = self.part(Part::Actions, h_flex(), cx);
        let actions = self
            .settles(actions, cx)
            .flex_wrap()
            .gap_2()
            .children(restart.map(|(agent, label)| {
                button("command-center-restart", language::text(cx, label))
                    .icon(Icon::new(IconName::RotateCw))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if this.pressed() {
                            this.loads(window);
                            agent.update(cx, |agent, cx| agent.start_again(window, cx));
                        }
                    }))
            }))
            .children(load)
            .child(self.open_button("command-center-open", key, cx))
            .children(self.render_profile(cx))
            .when(number.is_some(), |row| {
                let later = language::text(cx, "command_center.later");
                row.child(
                    button("command-center-later", later)
                        .ghost()
                        .on_click(cx.listener(|this, _, window, cx| {
                            if this.pressed() {
                                this.later(window, cx)
                            }
                        })),
                )
            })
            .children(close);
        let state = agent.map(|agent| {
            let said = agent.read(cx).last_said().map(str::to_string);
            let said = said.map(|said| self.render_said(&to, &said, &agent, cx));
            self.render_state(&talk, &agent, said, cx)
        });
        // Its card may not say it failed: another machine only refused it.
        let failed = match loaded {
            Loaded::Failed(why) if !failure_told => {
                let why = cut(why.trim());
                Some(status("command-center-not-loaded", why))
            }
            _ => None,
        };
        panel
            .children(failed)
            .children(about)
            .children(answers.map(|answers| self.settles(answers, cx)))
            .child(actions)
            .children(state.map(|state| self.settles(state, cx)))
            .children(link_menu)
    }

    /// The chosen session, while its own composer would offer its profile.
    fn offers_profile(&self, cx: &App) -> Option<Entity<SessionView>> {
        let to = self.recipient().filter(|to| to.subagent.is_none())?;
        if self.place(&to.talk, cx) != Place::Here {
            return None;
        }
        let agent = self.agent(&to.talk.key)?;
        let session = agent.read(cx);
        let offers = session.loaded(cx) == Loaded::Yes && session.profile_words(cx).is_some();
        offers.then_some(agent)
    }

    /// The profile picker opens for the session `of`, or closes.
    fn pick_profile(&mut self, of: Option<EntityId>, window: &mut Window, cx: &mut Context<Self>) {
        self.picks_profile = of;
        popover_open(PROFILE_MENU, of.is_some(), window, cx);
        cx.notify();
    }

    /// The picker goes with the session it is of: the button was all that held
    /// it.
    fn follow_profile(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let offered = self.offers_profile(cx).map(|agent| agent.entity_id());
        if self.picks_profile.is_some() && self.picks_profile != offered {
            self.pick_profile(None, window, cx);
        }
    }

    /// The profile the chosen session uses, and its composer's picker of them.
    fn render_profile(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let agent = self.offers_profile(cx)?;
        let id = agent.entity_id();
        let session = agent.read(cx);
        let words = session.profile_words(cx)?;
        let shows = self.picks_profile == Some(id);
        let trigger = button(PROFILE_MENU, words.name)
            .icon(Icon::new(IconName::Route))
            .aria_description(words.tip.clone())
            // Open, it would be over the picker.
            .when(!shows, |button| button.tooltip(words.tip))
            .max_w_full()
            .min_w_0()
            .overflow_hidden()
            .dropdown_caret(true);
        let (opens, closes) = (cx.entity().downgrade(), cx.entity().downgrade());
        let open = move |window: &mut Window, cx: &mut App| {
            let _ = opens.update(cx, |this, cx| this.pick_profile(Some(id), window, cx));
        };
        // The keyboard goes back by itself, unless something else took it.
        let close = move |_: bool, window: &mut Window, cx: &mut App| {
            let _ = closes.update(cx, |this, cx| this.pick_profile(None, window, cx));
        };
        let place = StyleRefinement::default().max_w_full().min_w_0();
        let session =
            session.profile_popover(agent.downgrade(), trigger, shows, open, Rc::new(close), cx);
        Some(session.trigger_style(place))
    }

    /// The chosen `subagent` of `to`, whose session is `agent`'s: what it
    /// needs, what it was asked, what it did and what came of it.
    fn render_subagent(
        &mut self,
        to: &Recipient,
        subagent: &SessionSubagent,
        agent: &Entity<SessionView>,
        cx: &mut Context<Self>,
    ) -> Div {
        let title = self.title(&to.talk);
        let about = agent.read(cx).subagent_context(&subagent.id);
        let words = subagent_words(subagent, cx);
        let name = |key: &'static str, cx: &App| language::text(cx, key).replace("{}", &title);
        let head = match &subagent.label {
            Some(task) => format!("{}, {}", subagent.name, one_line(task, LINE_MOST)),
            None => subagent.name.clone(),
        };
        let key = to.talk.key.clone();
        let see = button("command-center-see-session", name("command_center.see", cx));
        let of = name("command_center.subagent.of", cx);
        let of = quiet("command-center-position", of).flex_1();
        let mut panel =
            v_flex()
                .min_w_0()
                .gap_3()
                .child(
                    h_flex()
                        .min_w_0()
                        .gap_2()
                        .child(self.enters(0, of, cx))
                        .child(ui::header_actions().child(see.xsmall().ghost().on_click(
                            cx.listener(move |this, _, window, cx| {
                                if this.pressed() {
                                    this.choose(Some(key.clone()), window, cx)
                                }
                            }),
                        ))),
                )
                .child(
                    self.enters(1, v_flex(), cx)
                        .min_w_0()
                        .gap_1()
                        .child(heading("command-center-title", head))
                        .child(quiet("command-center-state", words.state).text_color(words.color)),
                );
        let Some(about) = about else {
            let gone = name("command_center.subagent.unlisted", cx);
            return panel
                .child(status("command-center-unlisted", gone))
                .child(self.render_goes(to, cx));
        };
        // Its session has its tab here.
        let (key, id) = (to.talk.key.clone(), subagent.id.clone());
        let open = language::text(cx, "session.activity.open_agents");
        let open = button("command-center-open-agents", open)
            .icon(Icon::new(IconName::Users))
            .on_click(cx.listener(move |this, _, _, cx| {
                if this.pressed() {
                    cx.emit(CommandCenterEvent::OpenAgents(key.clone(), id.clone()));
                }
            }));
        let actions = self.part(Part::Actions, h_flex(), cx);
        panel = panel.child(self.settles(actions, cx).child(open));
        let says = |id: &'static str, words: String| {
            text(id, Role::Paragraph, cut(&words))
                .text_sm()
                .line_clamp(FAILURE_LINES)
                .text_ellipsis()
        };
        let (needs, question) = match about.needs {
            Needs::Answer(question) => match question {
                Some(_) => (name("command_center.subagent.asks", cx), question),
                None => (name("command_center.subagent.waits", cx), None),
            },
            Needs::Turn => (name("command_center.subagent.queued", cx), None),
            Needs::Nothing => {
                let key = match subagent.state {
                    SubagentState::Running | SubagentState::Waiting => {
                        "command_center.subagent.works"
                    }
                    SubagentState::Finished => "command_center.subagent.ended",
                    SubagentState::Failed => "command_center.subagent.broke",
                    SubagentState::Stopped => "command_center.subagent.cancelled",
                };
                (language::text(cx, key), None)
            }
        };
        let needed = section(
            "command-center-needs",
            language::text(cx, "command_center.subagent.needs"),
        );
        panel = panel.child(
            self.enters(2, needed, cx)
                .child(says("command-center-needs-says", needs))
                .children(question.map(|question| {
                    says("command-center-needs-question", question)
                        .pl_2()
                        .border_l_2()
                        .border_color(ui::warning())
                })),
        );
        let asked = about.asked.filter(|asked| !asked.is_empty());
        let asked =
            asked.unwrap_or_else(|| language::text(cx, "command_center.subagent.asked_unknown"));
        let was_asked = section(
            "command-center-asked",
            name("command_center.subagent.asked", cx),
        );
        panel = panel.child(
            self.enters(3, was_asked, cx)
                .child(says("command-center-asked-says", asked)),
        );
        let did = section(
            "command-center-did",
            language::text(cx, "command_center.subagent.did"),
        );
        let did = self.enters(4, did, cx);
        let quiet_did = |key, cx: &App| quiet("command-center-did-says", language::text(cx, key));
        panel = panel.child(match about.did {
            Did::Reading => did.child(quiet_did("command_center.subagent.reading", cx)),
            Did::Unreadable => did.child(quiet_did("command_center.subagent.unreadable", cx)),
            Did::Steps { steps, .. } if steps.is_empty() => {
                did.child(quiet_did("command_center.subagent.did_nothing", cx))
            }
            Did::Steps { steps, more } => did
                .when(more, |did| {
                    did.child(quiet_did("command_center.subagent.latest_steps", cx))
                })
                .children(steps.into_iter().enumerate().map(|(ix, step)| {
                    let (icon, color) = match (step.running, step.failed) {
                        (true, _) => (IconName::ChevronRight, ui::petal()),
                        (_, true) => (IconName::X, ui::danger()),
                        _ => (IconName::Check, ui::muted()),
                    };
                    let says = one_line(&step.text, LINE_MOST);
                    h_flex()
                        .id(("command-center-step", ix))
                        .role(Role::ListItem)
                        .aria_label(says.clone())
                        .min_w_0()
                        .gap_2()
                        .text_sm()
                        .child(Icon::new(icon).xsmall().text_color(color))
                        .child(div().min_w_0().truncate().child(says))
                })),
        });
        if let Some(why) = about.failure {
            let title = language::text(cx, "command_center.subagent.failure");
            panel = panel.child(
                self.enters(5, section("command-center-failure-title", title), cx)
                    .child(says("command-center-failure", why.trim().to_string())),
            );
        }
        if let Some(said) = about.said {
            let title = match subagent.state {
                SubagentState::Finished => "command_center.subagent.result",
                _ => "command_center.last_said",
            };
            let said = self.render_said(to, &said, agent, cx).text_sm();
            let title = language::text(cx, title);
            let said = section("command-center-said-title", title).child(said);
            panel = panel.child(self.settles(said, cx));
        }
        panel.child(self.enters(5, self.render_goes(to, cx), cx))
    }

    /// Where goes what is written about a subagent, and what it doesn't do.
    fn render_goes(&self, to: &Recipient, cx: &App) -> Div {
        let title = self.title(&to.talk);
        let asks = self.asks_in(&to.talk, cx).is_some();
        let goes = language::text(cx, "command_center.subagent.goes").replace("{}", &title);
        v_flex()
            .min_w_0()
            .gap_1()
            .child(quiet("command-center-goes", goes))
            .when(asks, |says| {
                let not = language::text(cx, "command_center.subagent.not_answer");
                says.child(status(
                    "command-center-not-answer",
                    not.replace("{}", &title),
                ))
            })
    }

    /// What `to`, in the session of `agent`, last `said`: its first lines, or
    /// all of it.
    fn render_said(
        &mut self,
        to: &Recipient,
        said: &str,
        agent: &Entity<SessionView>,
        cx: &mut Context<Self>,
    ) -> Div {
        let said = said.trim();
        let said = match self.all_said {
            true => said.to_string(),
            false => cut(said),
        };
        let drawn = self.drawn_said(to, &said, cx);
        let more = self.all_said || drawn.read(cx).is_clamped();
        let markdown = prose(agent.downgrade(), &drawn);
        let markdown = match self.all_said {
            true => markdown,
            false => markdown.max_lines(SAID_LINES),
        };
        v_flex()
            .min_w_0()
            .gap_1()
            .child(
                div()
                    .id("command-center-said")
                    .debug_selector(|| "command-center-said".into())
                    .role(Role::Paragraph)
                    .aria_label(one_line(&without_marks(&said), SAID_MOST))
                    .min_w_0()
                    .child(markdown),
            )
            .when(more, |said| {
                let label = match self.all_said {
                    true => "command_center.said.less",
                    false => "command_center.said.more",
                };
                let more = button("command-center-said-more", language::text(cx, label));
                said.child(
                    h_flex().child(more.xsmall().ghost().on_click(cx.listener(
                        |this, _, _, cx| {
                            if this.pressed() {
                                this.all_said = !this.all_said;
                                cx.notify();
                            }
                        },
                    ))),
                )
            })
    }

    /// What `agent`'s session is at: what it last `said`, its tasks, its
    /// subagents, its last notice and its resources.
    fn render_state(
        &mut self,
        talk: &Talk,
        agent: &Entity<SessionView>,
        said: Option<Div>,
        cx: &mut Context<Self>,
    ) -> Div {
        let tasks = self.render_tasks(agent, cx);
        let subagents = agent.read(cx).subagents();
        let subagents = (!subagents.is_empty()).then(|| self.render_agents(talk, subagents, cx));
        let notice = self.render_notice(&talk.key, agent, cx);
        let resources = self.render_resources(agent, cx);
        let parts = [&said, &tasks, &subagents, &notice, &resources];
        let quiet_now = parts.iter().all(|part| part.is_none());
        // Until its agent says which session it has, nothing is known of it.
        // One that stopped has its reason in the place of that.
        let nothing = match agent.read(cx) {
            agent if agent.stopped() => None,
            agent if agent.pi_id().is_none() => Some("command_center.loading"),
            _ => Some("command_center.nothing_yet"),
        };
        let nothing = nothing.filter(|_| quiet_now);
        let section =
            |id: &'static str, title: &'static str| section(id, language::text(cx, title));
        v_flex()
            .min_w_0()
            .gap_3()
            .text_sm()
            .children(said.map(|said| {
                section("command-center-said-title", "command_center.last_said").child(said)
            }))
            .children(tasks)
            .children(subagents)
            .children(notice)
            .children(resources)
            .children(nothing.map(|says| quiet("command-center-nothing", language::text(cx, says))))
    }

    /// The `subagents` of the session of `talk`: the ones at work or waiting
    /// and the last launched, or all of them. Each one shows what it is about.
    fn render_agents(
        &mut self,
        talk: &Talk,
        subagents: Vec<SessionSubagent>,
        cx: &mut Context<Self>,
    ) -> Div {
        use SubagentState::{Running, Waiting};
        let title = language::text(cx, "command_center.subagents");
        let hidden = self.map.folds.subagents(&talk.key) == Subagents::Hidden;
        let of = talk.key.clone();
        let label = language::text(cx, fold_label(hidden));
        // Folded, how many there are says what is in there.
        let count = hidden.then(|| {
            let count = div().text_xs().text_color(ui::muted());
            count.child(subagents.len().to_string())
        });
        // The same button, which keeps the keyboard.
        let fold = reached(ActionButton::new("command-center-subagents-fold"))
            .debug_selector(|| "command-center-subagents-fold".into())
            .xsmall()
            .ghost()
            .icon(fold_icon(hidden))
            .aria_label(label.clone())
            .tooltip(label)
            .on_click(cx.listener(move |this, _, _, cx| {
                if this.pressed() {
                    this.hide_subagents(&of, cx);
                }
            }));
        let fold = self.part(Part::Fold, h_flex(), cx).child(fold);
        let head = section("command-center-subagents", title);
        let head = h_flex().gap_2().child(head).children(count).child(fold);
        let list = v_flex().min_w_0().gap_1().child(head);
        if hidden {
            return list;
        }
        let active = subagents.iter();
        let active: Vec<_> = active
            .map(|subagent| matches!(subagent.state, Running | Waiting))
            .collect();
        let seen = self.rest_seen(cx);
        let folding = self.unfolding.is_some() && !cx.reduce_motion();
        let shown = match self.all_subagents || folding {
            true => subagents.len(),
            false => SUBAGENTS_MOST,
        };
        let listed = subagents_listed(&active).into_iter().take(shown);
        let rows = listed.enumerate().map(|(ix, at)| {
            let subagent = subagents[at].clone();
            let focus = self.agent_focus.entry(subagent.id.clone());
            let focus = focus.or_insert_with(|| cx.focus_handle()).clone();
            let words = subagent_words(&subagent, cx);
            // By the subagent: a press ends on the one it began on.
            let id = SharedString::from(format!("command-center-subagent-{}", subagent.id));
            let to = Recipient {
                talk: talk.clone(),
                subagent: Some(subagent),
            };
            let row = choice(id, words.heard)
                .debug_selector(move || format!("command-center-subagent-{ix}"));
            self.follows(row, &focus, cx)
                .track_focus(&focus.tab_index(0).tab_stop(true))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .child(div().truncate().child(words.name))
                        .children(words.more.map(|more| {
                            div()
                                .truncate()
                                .text_xs()
                                .text_color(ui::muted())
                                .child(more)
                        })),
                )
                .child(ui::chip(words.state, words.color).flex_none())
                .on_click(cx.listener(move |this, _, window, cx| {
                    if this.pressed() {
                        this.choose_to(Some(to.clone()), window, cx);
                    }
                }))
                .test_support()
        });
        let mut rows: Vec<_> = rows.collect();
        let rest = rows.split_off(rows.len().min(SUBAGENTS_MOST));
        let list = list.children(rows);
        if subagents.len() <= SUBAGENTS_MOST {
            return list;
        }
        let label = match self.all_subagents {
            true => language::text(cx, "command_center.map.fewer"),
            false => language::text(cx, "command_center.tasks.more")
                .replace("{}", &(subagents.len() - SUBAGENTS_MOST).to_string()),
        };
        // The same button, which keeps the keyboard.
        let toggle = button("command-center-subagents-more", label);
        let toggle = toggle
            .xsmall()
            .ghost()
            .on_click(cx.listener(|this, _, _, cx| {
                if this.pressed() {
                    this.toggle_list(cx);
                    cx.notify();
                }
            }));
        // They come out from under the first ones, and what is under them makes
        // room; the gap of the list goes with them.
        let tall = self.rest_tall.clone();
        let measure = canvas(
            move |bounds, window, _| tall.set(at_100(bounds.size, window).height),
            |_, _, _, _| {},
        );
        let rest = (!rest.is_empty()).then(|| {
            let rows = v_flex().relative().flex_none().gap_1().pt_1();
            let rows = rows.child(measure.absolute().top_0().left_0().size_full());
            let rest = v_flex().mt(rems(-0.25)).child(rows.children(rest));
            rest.when(folding, |rest| {
                rest.overflow_hidden()
                    .h(rems(self.rest_tall.get() * seen / 16.))
                    .opacity(seen)
            })
        });
        list.children(rest)
            .child(self.part(Part::Subagents, h_flex(), cx).child(toggle))
    }

    /// The pages `agent`'s conversation names and the files it wrote: the last
    /// ones, or all of them.
    fn render_resources(
        &mut self,
        agent: &Entity<SessionView>,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let resources = agent.read(cx).points();
        let count = resources.len();
        let shown = match self.all_resources {
            true => count,
            false => RESOURCES_MOST,
        };
        let rows = resources.into_iter().take(shown).enumerate();
        let rows: Vec<_> = rows
            .map(|(ix, resource)| {
                let (icon, kind) = match resource.kind {
                    Kind::PullRequest => {
                        (IconName::GitBranch, "command_center.resource.pull_request")
                    }
                    Kind::Issue => (IconName::CircleDot, "command_center.resource.issue"),
                    Kind::Local => (IconName::Server, "command_center.resource.local"),
                    Kind::Page => (IconName::Globe, "command_center.resource.page"),
                    Kind::File => (IconName::FileText, "command_center.resource.file"),
                };
                let kind = language::text(cx, kind);
                let focus = self.agent_focus.entry(resource.at.clone());
                let focus = focus.or_insert_with(|| cx.focus_handle()).clone();
                let name = one_line(&resource.name, LINE_MOST);
                let id = SharedString::from(format!("command-center-resource-{}", resource.at));
                let row = choice(id, format!("{kind}, {name}"))
                    .debug_selector(move || format!("command-center-resource-{ix}"));
                let (whole, agent) = (resource.at.clone(), agent.clone());
                self.follows(row, &focus, cx)
                    .track_focus(&focus.tab_index(0).tab_stop(true))
                    .tooltip(move |window, cx| ui::tooltip(whole.clone()).build(window, cx))
                    .child(Icon::new(icon).small().text_color(ui::muted()))
                    .child(div().flex_1().min_w_0().truncate().child(name))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if this.pressed() {
                            agent.update(cx, |agent, cx| agent.open_resource(&resource, cx));
                        }
                    }))
                    .test_support()
            })
            .collect();
        if rows.is_empty() {
            return None;
        }
        let title = language::text(cx, "command_center.resources");
        let list = section("command-center-resources", title).children(rows);
        Some(list.when(count > RESOURCES_MOST, |list| {
            let label = match self.all_resources {
                true => language::text(cx, "command_center.map.fewer"),
                false => language::text(cx, "command_center.tasks.more")
                    .replace("{}", &(count - RESOURCES_MOST).to_string()),
            };
            let toggle = button("command-center-resources-more", label);
            let toggle = toggle.xsmall().ghost();
            list.child(
                h_flex().child(toggle.on_click(cx.listener(|this, _, _, cx| {
                    if this.pressed() {
                        this.all_resources = !this.all_resources;
                        cx.notify();
                    }
                }))),
            )
        }))
    }

    /// The tasks of `agent`'s session, in the order of its list: around the
    /// one under way when they are many, or all of them.
    fn render_tasks(&self, agent: &Entity<SessionView>, cx: &mut Context<Self>) -> Option<Div> {
        let to_do = agent.read(cx).to_do()?;
        let count = to_do.tasks.len();
        let shown = match self.all_tasks {
            true => 0..count,
            false => to_do.around(TASKS_MOST),
        };
        let tasks = to_do.tasks[shown.clone()].iter().enumerate();
        let tasks: Vec<_> = tasks.map(|(ix, task)| render_task(ix, task, cx)).collect();
        let done = tasks_done(&to_do, cx);
        let toggle = |id: &'static str, label: String, cx: &mut Context<Self>| {
            let toggle = button(id, label).xsmall().ghost();
            h_flex().child(toggle.on_click(cx.listener(|this, _, _, cx| {
                if this.pressed() {
                    this.all_tasks = !this.all_tasks;
                    cx.notify();
                }
            })))
        };
        let more = |id, hidden: usize, cx: &mut Context<Self>| {
            let label = language::text(cx, "command_center.tasks.more");
            (hidden > 0).then(|| toggle(id, label.replace("{}", &hidden.to_string()), cx))
        };
        let title = language::text(cx, "command_center.tasks");
        let head = h_flex()
            .min_w_0()
            .child(section("command-center-to-do", title).flex_1())
            .child(quiet("command-center-to-do-done", done).flex_none());
        Some(
            v_flex()
                .min_w_0()
                .gap_1()
                .child(head)
                .children(more("command-center-to-do-before", shown.start, cx))
                .children(tasks)
                .children(more("command-center-to-do-after", count - shown.end, cx))
                .when(self.all_tasks && count > TASKS_MOST, |list| {
                    let fewer = language::text(cx, "command_center.map.fewer");
                    list.child(toggle("command-center-to-do-fewer", fewer, cx))
                }),
        )
    }

    /// What the agent told `about` its question: the start of each text, or
    /// all of them.
    fn render_about(&self, about: &SessionQuestionContext, cx: &mut Context<Self>) -> Option<Div> {
        let parts = [
            ("command_center.about.happening", &about.happening),
            ("command_center.about.done", &about.done),
            ("command_center.about.risk", &about.risk),
            ("command_center.about.recommendation", &about.recommendation),
            ("command_center.about.if_unanswered", &about.if_unanswered),
        ];
        let told = parts.into_iter();
        let told = told.filter_map(|(title, says)| Some((title, says.as_deref()?.trim())));
        let told: Vec<_> = told.filter(|(_, says)| !says.is_empty()).collect();
        if told.is_empty() {
            return None;
        }
        let long = told
            .iter()
            .any(|(_, says)| one_line(says, ABOUT_MOST) != *says);
        let parts = told.into_iter().enumerate().map(|(ix, (title, says))| {
            let says = match self.all_about {
                true => says.to_string(),
                false => one_line(says, ABOUT_MOST),
            };
            self.enters(2 + ix, section(title, language::text(cx, title)), cx)
                .child(text((title, 0_usize), Role::Paragraph, says).text_sm())
        });
        let parts: Vec<_> = parts.collect();
        let label = match self.all_about {
            true => "command_center.said.less",
            false => "command_center.about.more",
        };
        Some(
            v_flex()
                .min_w_0()
                .gap_2()
                .children(parts)
                .when(long, |about| {
                    let more = button("command-center-about-more", language::text(cx, label));
                    let more = more.xsmall().ghost();
                    let part = self.part(Part::About, h_flex(), cx);
                    about.child(self.settles(part, cx).child(more.on_click(cx.listener(
                        |this, _, _, cx| {
                            if this.pressed() {
                                this.all_about = !this.all_about;
                                cx.notify();
                            }
                        },
                    ))))
                }),
        )
    }

    /// The question being read: its message, and the options or the buttons
    /// that answer it. Its own words are written in the one field there is.
    fn render_answers(
        &self,
        talk: &Talk,
        reading: Option<SessionQuestion>,
        told: QuestionContext,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let standing = self.standing(cx);
        let asks_more = self.asks_in(talk, cx).is_some();
        let on = |say: &'static str, go: &'static str, cx: &mut Context<Self>| {
            v_flex()
                .gap_2()
                .child(status("command-center-standing", language::text(cx, say)))
                .child(
                    h_flex().child(
                        button("command-center-see-question", language::text(cx, go))
                            .on_click(cx.listener(|this, _, window, cx| this.read_on(window, cx))),
                    ),
                )
        };
        let Some(question) = reading else {
            return (standing == Standing::New).then(|| {
                on(
                    "command_center.new_question",
                    "command_center.see_question",
                    cx,
                )
            });
        };
        let area = v_flex().min_w_0().gap_1();
        let live = standing == Standing::Current;
        let away = standing == Standing::Away;
        // An answered one stays where it is until the next one comes, and any
        // while its machine is out of reach.
        let answered = standing == Standing::Answered;
        let shown = live || answered || away;
        let area = match &question.kind {
            QuestionKind::Choose(options) if shown => {
                let labels = question.shown(cx).1;
                let options = options.iter().enumerate();
                let options = options.filter(|(_, option)| !OWN_WORDS.contains(&option.as_str()));
                area.children(options.enumerate().map(|(at, (ix, option))| {
                    let (value, label) = (option.clone(), labels[ix].clone());
                    let told = told.options.get(ix).filter(|told| told.label == *option);
                    let heard = match told.and_then(|told| told.description.as_ref()) {
                        Some(means) => format!("{label}, {means}"),
                        None => label.clone(),
                    };
                    let row = choice(("command-center-option", at), heard);
                    let row = row.child(option_words(ix, &label, told));
                    self.option(row, at, value, label, live, cx)
                }))
            }
            QuestionKind::Several(options) if shown => {
                let rows = options.iter().filter_map(|option| {
                    let (marked, label) = checkbox_option(option)?;
                    Some((option, marked, label))
                });
                let marked = rows.clone().filter(|(_, marked, _)| *marked);
                let marked: Vec<_> = marked.map(|(_, _, label)| label).collect();
                let marked = marked.join(", ");
                let rows = rows.enumerate().map(|(ix, (option, marked, label))| {
                    let told = told.options.get(ix).filter(|told| told.label == label);
                    let state = match marked {
                        true => "command_center.option.chosen",
                        false => "command_center.option.not_chosen",
                    };
                    let state = language::text(cx, state);
                    let heard = match told.and_then(|told| told.description.as_ref()) {
                        Some(means) => format!("{label}, {means}, {state}"),
                        None => format!("{label}, {state}"),
                    };
                    let row = choice(("command-center-option", ix), heard)
                        .role(Role::CheckBox)
                        .aria_toggled(marked.into())
                        .child(checkbox_box(marked))
                        .child(option_words(ix, label, told));
                    self.option(row, ix, option.clone(), label.to_string(), live, cx)
                });
                let rows: Vec<_> = rows.collect();
                // What ends the list, as its agent calls it.
                let ends = options.iter().enumerate();
                let ends = ends.filter(|(_, option)| {
                    checkbox_option(option).is_none() && !OWN_WORDS.contains(&option.as_str())
                });
                let ends = ends.map(|(ix, option)| {
                    let value = option.clone();
                    let words = match marked.is_empty() {
                        true => value.clone(),
                        false => marked.clone(),
                    };
                    reached(ActionButton::new(("command-center-list", ix)).small())
                        .debug_selector(move || format!("command-center-list-{ix}"))
                        .label(option.clone())
                        .disabled(!live)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            let answer = UiAnswer::Value(value.clone());
                            this.answer(answer, &words, window, cx)
                        }))
                });
                let ends: Vec<_> = ends.collect();
                let part = self.part(Part::Ends, h_flex(), cx);
                area.children(rows)
                    .child(part.flex_wrap().gap_2().mt_1().children(ends))
            }
            QuestionKind::Confirm { message } => area
                .when(!message.is_empty(), |area| {
                    area.child(text(
                        "command-center-confirm",
                        Role::Paragraph,
                        message.clone(),
                    ))
                })
                .when(live || away, |area| {
                    let give = |id, key, yes: bool| {
                        let label = language::text(cx, key);
                        let words = label.clone();
                        let button = match yes {
                            true => main_button(id, label),
                            false => button(id, label),
                        };
                        button
                            .disabled(away)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.answer(UiAnswer::Confirmed(yes), &words, window, cx)
                            }))
                    };
                    area.child(
                        h_flex()
                            .gap_2()
                            .child(give("command-center-yes", "session.dialogs.yes", true))
                            .child(give("command-center-no", "session.dialogs.no", false)),
                    )
                }),
            QuestionKind::OpenSession if live || away => {
                let say = match told.several {
                    true => "command_center.takes_several",
                    false => "command_center.needs_tab",
                };
                area.children(told.options.iter().enumerate().map(|(ix, option)| {
                    let mark = told.several.then_some(match option.marked {
                        true => (IconName::Check, "command_center.option.chosen"),
                        false => (IconName::Minus, "command_center.option.not_chosen"),
                    });
                    let state = mark.map(|(_, state)| language::text(cx, state));
                    let heard = [
                        Some(&option.label),
                        option.description.as_ref(),
                        state.as_ref(),
                    ];
                    let heard: Vec<_> = heard.into_iter().flatten().map(String::as_str).collect();
                    h_flex()
                        .id(("command-center-offered", ix))
                        .role(Role::ListItem)
                        .aria_label(heard.join(", "))
                        .min_w_0()
                        .px_3()
                        .py_1()
                        .gap_2()
                        .text_sm()
                        .children(
                            mark.map(|(icon, _)| Icon::new(icon).xsmall().text_color(ui::muted())),
                        )
                        .child(option_words(ix, &option.label, Some(option)))
                }))
                .child(status("command-center-needs-tab", language::text(cx, say)))
            }
            _ => area,
        };
        let say = match (self.answering(), &question.kind) {
            (Some(_), QuestionKind::Write { .. }) => "command_center.write_above",
            (Some(_), _) => "command_center.or_write",
            (None, _) => "command_center.takes_options",
        };
        // What to write above, and what comes of it.
        let above = live && !matches!(question.kind, QuestionKind::OpenSession);
        let area = area.when(above, |area| {
            area.child(
                quiet("command-center-or-write", language::text(cx, say))
                    .debug_selector(|| "command-center-or-write".into())
                    .mt_1(),
            )
        });
        Some(match standing {
            Standing::Away => {
                let say = language::text(cx, "command_center.away");
                area.child(status("command-center-standing", say).mt_1())
            }
            Standing::Answered => {
                let say = language::text(cx, "command_center.next_question");
                area.child(quiet("command-center-next", say).mt_1())
            }
            Standing::Passing => {
                let say = language::text(cx, "command_center.own_words_passing");
                let cancel = language::text(cx, "command_center.own_words_cancel");
                let cancel = button("command-center-cancel-words", cancel)
                    .on_click(cx.listener(|this, _, window, cx| this.keep_own_words(window, cx)));
                let mut own_words = self.own_words.iter();
                let words = own_words.find(|words| words.talk == *talk);
                let words = words.map(|words| one_line(&words.message.words(), LINE_MOST));
                area.child(status("command-center-standing", say))
                    .children(words.map(|words| {
                        text("command-center-passing", Role::Paragraph, words)
                            .line_clamp(2)
                            .text_ellipsis()
                    }))
                    .child(h_flex().child(cancel))
            }
            Standing::Gone => {
                let say = if asks_more {
                    "command_center.changed"
                } else {
                    "command_center.gone"
                };
                let go = match asks_more {
                    true => "command_center.see_question",
                    false => "command_center.go_on",
                };
                let instead =
                    self.written(cx).then(|| {
                        let label = language::text(cx, "command_center.send_instead");
                        h_flex().child(button("command-center-send-instead", label).on_click(
                            cx.listener(|this, _, window, cx| this.send_instead(window, cx)),
                        ))
                    });
                area.child(on(say, go, cx)).children(instead)
            }
            _ => area,
        })
    }

    /// The `row` of the option `at`, read as `label`, which answers with
    /// `value` while the question is `live`.
    fn option(
        &self,
        row: Stateful<Div>,
        at: usize,
        value: String,
        label: String,
        live: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        row.debug_selector(move || format!("command-center-option-{at}"))
            .bg(ui::raised())
            .when_some(self.option_focus.get(at), |row, focus| {
                let number = at + 1;
                let key = ui::kbd(number.to_string()).flex_none();
                self.follows(row, focus, cx)
                    .track_focus(&focus.clone().tab_index(0).tab_stop(true))
                    .child(
                        key.debug_selector(move || format!("command-center-option-key-{number}")),
                    )
            })
            .map(|row| match live {
                true => row.on_click(cx.listener(move |this, _, window, cx| {
                    let answer = UiAnswer::Value(value.clone());
                    this.answer(answer, &label, window, cx)
                })),
                false => row.opacity(0.6),
            })
            .test_support()
            .a11y_disabled(!live)
            .into_any_element()
    }
}

/// A menu of the `choices` there are when it opens, each of which does
/// `choose`.
fn menu_of(
    view: WeakEntity<CommandCenter>,
    height: Pixels,
    choices: fn(&CommandCenter, &App) -> Vec<Choice>,
    choose: fn(&mut CommandCenter, &Choice, &mut Window, &mut Context<CommandCenter>),
) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static {
    move |menu, _, cx| {
        let menu = menu.scrollable(true).max_h(height);
        let Some(this) = view.upgrade() else {
            return menu;
        };
        let choices = choices(this.read(cx), cx);
        choices.into_iter().fold(menu, |menu, choice| {
            let view = view.clone();
            let (name, selector) = (choice.name.clone(), choice.selector.clone());
            menu.item(
                PopupMenuItem::element(move |_, _| {
                    let selector = selector.clone();
                    div().debug_selector(move || selector).child(name.clone())
                })
                .accessibility_label(choice.name.clone())
                .checked(choice.chosen)
                .on_click(move |_, window, cx| {
                    let _ = view.update(cx, |this, cx| choose(this, &choice, window, cx));
                }),
            )
        })
    }
}

/// One of the menu of who gets what is written.
struct Choice {
    to: Option<Recipient>,
    /// The workspace of a new session, when it isn't the one shown.
    new_in: Option<String>,
    name: String,
    selector: String,
    chosen: bool,
}

/// `size` in px at 100 %.
pub(super) fn at_100(size: Size<Pixels>, window: &Window) -> Size<f32> {
    size.map(|side| side.as_f32() * 16. / window.rem_size().as_f32())
}

/// A part of the panel, under its title.
pub(super) fn section(id: &'static str, title: String) -> Div {
    let label = ui::section_label(title.clone());
    let head = div().id(id).role(Role::Heading).aria_label(title);
    v_flex().min_w_0().gap_1().child(head.child(label))
}

/// A task of a list, with what it is on or waits for.
fn render_task(ix: usize, task: &TodoTask, cx: &App) -> impl IntoElement + use<> {
    let note = task.note.as_deref().map(|note| one_line(note, LINE_MOST));
    let note = note.filter(|note| !note.is_empty());
    let mark = |color: Hsla| {
        div()
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .size(rems(1.))
            .mt(rems(2. / 16.))
            .rounded(rems(5. / 16.))
            .border_1()
            .border_color(color)
            .text_xs()
            .text_color(color)
    };
    let title = one_line(&task.title, LINE_MOST);
    let name = div().child(title.clone());
    let (state, mark, name, note, color) = match task.status.as_str() {
        "done" => (
            "command_center.task.done",
            mark(ui::success()).child(Icon::new(IconName::Check).xsmall()),
            name.text_color(ui::muted()),
            None,
            ui::muted(),
        ),
        "in_progress" => (
            "command_center.task.now",
            mark(ui::petal()).child(div().size(rems(0.5)).rounded_full().bg(ui::petal())),
            name.font_weight(FontWeight::SEMIBOLD),
            note,
            ui::muted(),
        ),
        "blocked" => {
            let waits = language::text(cx, "command_center.task.waits");
            (
                "command_center.task.blocked",
                mark(ui::warning()).child("!"),
                name,
                note.map(|note| waits.replace("{}", &note)),
                ui::warning(),
            )
        }
        _ => (
            "command_center.task.pending",
            mark(ui::muted()),
            name,
            None,
            ui::muted(),
        ),
    };
    let heard = [Some(title), Some(language::text(cx, state)), note.clone()];
    let heard: Vec<_> = heard.into_iter().flatten().collect();
    let note = note.map(|note| div().text_xs().text_color(color).child(note));
    h_flex()
        .id(("command-center-task", ix))
        .role(Role::ListItem)
        .aria_label(heard.join(", "))
        .items_start()
        .min_w_0()
        .gap_2()
        .py(rems(2. / 16.))
        .child(mark)
        .child(v_flex().flex_1().min_w_0().child(name).children(note))
}

/// What a row says of a subagent.
pub(super) struct SubagentWords {
    /// Which one it is.
    pub(super) name: String,
    /// Its task, else what it does now.
    pub(super) task: Option<String>,
    /// Both of them: what yields first.
    pub(super) more: Option<String>,
    pub(super) state: String,
    pub(super) color: Hsla,
    pub(super) heard: String,
}

pub(super) fn subagent_words(subagent: &SessionSubagent, cx: &App) -> SubagentWords {
    let (key, color) = match subagent.state {
        SubagentState::Running => ("command_center.subagent.running", ui::petal()),
        SubagentState::Waiting => ("command_center.subagent.waiting", ui::info()),
        SubagentState::Finished => ("command_center.subagent.finished", ui::success()),
        SubagentState::Failed => ("command_center.subagent.failed", ui::danger()),
        SubagentState::Stopped => ("command_center.subagent.stopped", ui::muted()),
    };
    let state = language::text(cx, key);
    let name = subagent.name.clone();
    let says = [&subagent.label, &subagent.doing].into_iter().flatten();
    let says = says.map(|text| one_line(text, LINE_MOST));
    let says = says.filter(|text| !text.is_empty()).collect::<Vec<_>>();
    let heard = match &says[..] {
        [task, doing] => format!("{name}, {task}, {state}, {doing}"),
        [task] => format!("{name}, {task}, {state}"),
        _ => format!("{name}, {state}"),
    };
    let more = (!says.is_empty()).then(|| says.join(" · "));
    SubagentWords {
        name,
        task: says.first().cloned(),
        more,
        state,
        color,
        heard,
    }
}

/// A row to choose or answer with, which Tab reaches.
pub(super) fn choice(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Stateful<Div> {
    let row = ui::option_row(id, false)
        .role(Role::Button)
        .aria_label(label)
        .py_1()
        .border_1()
        .border_color(transparent_black());
    ui::tab_stop(row).focus_visible(focused)
}

/// An option, over what it means and how it would look, when that is known.
fn option_words(ix: usize, option: &str, told: Option<&QuestionOption>) -> Div {
    let means = told.and_then(|told| told.description.clone());
    let preview = told.and_then(|told| told.preview.as_deref()).map(cut);
    v_flex()
        .flex_1()
        .min_w_0()
        .child(option.to_string())
        .children(means.map(|means| div().text_xs().text_color(ui::muted()).child(means)))
        .children(preview.map(|preview| {
            text(("command-center-preview", ix), Role::Paragraph, preview)
                .mt_1()
                .text_xs()
                .font_family(ui::mono())
                .text_color(ui::muted())
                .line_clamp(FAILURE_LINES)
                .text_ellipsis()
        }))
}

/// At most [`SAID_MOST`] letters of `text`.
pub(super) fn cut(text: &str) -> String {
    match text.char_indices().nth(SAID_MOST) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text.to_string(),
    }
}

fn status(id: &'static str, words: String) -> Stateful<Div> {
    text(id, Role::Status, words)
        .text_xs()
        .text_color(ui::warning())
}

#[cfg(test)]
mod tests {
    use super::{StyleRefinement, focused};

    /// A quiet button has no surface: a shadow outside it would fill it, and
    /// its muted words would be lost on the accent.
    #[test]
    fn the_keyboards_line_stays_on_the_edge_of_a_button() {
        let shadows = focused(StyleRefinement::default()).box_shadow;
        let shadows = shadows.expect("a line around it");
        assert!(!shadows.is_empty());
        assert!(shadows.iter().all(|shadow| shadow.inset));
    }
}
