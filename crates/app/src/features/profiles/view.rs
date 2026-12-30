//! The screen's render: the profile list, the selected profile's editor, the
//! confirmation card and the footer, each in a child module. The list and
//! the editor sit side by side, or take the screen in turn when they don't
//! fit together (`gentle_core::profiles::library_list_width`).

use crate::shared::button::ActionButton;
use gentle_core::profiles::library_list_width;
use gpui_kit::assets::IconName;
use gpui_kit::base::FocusTrapElement as _;
use gpui_kit::component::input::Input;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::features::workspace::CloseOverlay;
use crate::shared::language;
use crate::shared::ui;

use super::{Leave, NameMode, ProfilesView};

mod cells;
mod confirm;
mod editor;
mod footer;
mod model_menu;
mod more_menu;
mod profile_list;

/// The screen's width at most, px at 100 %.
const MAX_W: f32 = 1100.;
const MAX_H: f32 = 760.;

impl ProfilesView {
    /// The screen's width in px at 100 %: as measured last frame, or what
    /// the window leaves it on the first one.
    fn screen_width(&self, window: &Window) -> f32 {
        let measured = self.library.width.get();
        if measured > 0. {
            return measured;
        }
        let window_width = window.viewport_size().width.as_f32();
        (window_width * 16. / window.rem_size().as_f32() - 64.).min(MAX_W)
    }

    /// Records the screen's width and redraws when it changes, so a resize,
    /// the rails or the interface size reach the layout.
    fn measure(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let width = self.library.width.clone();
        let view = cx.entity().downgrade();
        canvas(
            move |bounds, window, cx| {
                let measured = bounds.size.width.as_f32() * 16. / window.rem_size().as_f32();
                if (measured - width.get()).abs() >= 0.5 {
                    width.set(measured);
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

    /// Esc closes what is open in the screen first, then the screen, which
    /// asks about unsaved edits.
    fn on_escape(&mut self, _: &CloseOverlay, window: &mut Window, cx: &mut Context<Self>) {
        if self.confirm.take().is_none()
            && self.name_mode.take().is_none()
            && self.custom_target.take().is_none()
        {
            self.leave(Leave::Close, window, cx);
        }
        cx.notify();
    }

    fn render_header(&self, two_panes: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let machine =
            language::text(cx, "profiles.header.on").replace("{machine}", &self.machine_label(cx));
        let ready = !self.loading && self.error.is_none();
        let import = ActionButton::new("profile-import")
            .icon(Icon::new(IconName::Download))
            .disabled(self.busy)
            .on_click(cx.listener(|this, _, _, cx| this.import_profile(cx)));
        let new = ActionButton::new("profile-new")
            .icon(Icon::new(IconName::Plus))
            .disabled(self.busy)
            .on_click(cx.listener(|this, _, window, cx| this.leave(Leave::New, window, cx)));
        // The labels yield first; the actions stay.
        let (import, new) = if two_panes {
            (
                import
                    .xsmall()
                    .ghost()
                    .label(language::text(cx, "profiles.header.import"))
                    .tooltip(language::text(cx, "profiles.list.import")),
                new.xsmall()
                    .label(language::text(cx, "profiles.header.new")),
            )
        } else {
            (
                import
                    .xsmall()
                    .ghost()
                    .tooltip(language::text(cx, "profiles.list.import")),
                new.xsmall()
                    .tooltip(language::text(cx, "profiles.header.new")),
            )
        };
        ui::screen_header()
            .flex_shrink_0()
            .child(
                Icon::new(IconName::Route)
                    .small()
                    .flex_shrink_0()
                    .text_color(ui::muted()),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .text_base()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(ui::fg())
                    .child(language::text(cx, "profiles.title")),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_xs()
                    .text_color(ui::muted())
                    .child(machine),
            )
            .child(
                ui::header_actions()
                    .items_center()
                    .when(self.busy, |d| {
                        d.child(Spinner::new().small().color(ui::muted()))
                    })
                    .when(ready, |d| {
                        d.child(ui::tab_stop(import)).child(ui::tab_stop(new))
                    })
                    .child(ui::tab_stop(
                        ActionButton::new("profiles-refresh")
                            .ghost()
                            .xsmall()
                            .icon(Icon::new(IconName::RefreshCw))
                            .tooltip(language::text(cx, "profiles.refresh"))
                            .disabled(self.busy)
                            .on_click(cx.listener(|this, _, _, cx| this.reload(cx))),
                    ))
                    .child(ui::tab_stop(
                        ActionButton::new("profiles-close")
                            .tooltip(language::text(cx, "ui.close"))
                            .ghost()
                            .xsmall()
                            .icon(Icon::new(IconName::X))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.leave(Leave::Close, window, cx)
                            })),
                    )),
            )
    }

    /// The name asked for by New, Duplicate or Rename.
    fn render_name(&self, mode: NameMode, cx: &mut Context<Self>) -> impl IntoElement {
        let selected = self.selected.as_deref().unwrap_or_default();
        let title = match mode {
            NameMode::New => language::text(cx, "profiles.name.new"),
            NameMode::Duplicate => format!(
                "{}{selected}{}",
                language::text(cx, "profiles.name.duplicate_prefix"),
                language::text(cx, "profiles.name.duplicate_suffix")
            ),
            NameMode::Rename => format!(
                "{}{selected}{}",
                language::text(cx, "profiles.name.rename_prefix"),
                language::text(cx, "profiles.name.rename_suffix")
            ),
        };
        h_flex()
            .flex_none()
            .px_5()
            .py_3()
            .gap_2()
            .flex_wrap()
            .bg(ui::raised())
            .child(
                div()
                    .min_w_0()
                    .text_xs()
                    .text_color(ui::muted())
                    .child(title),
            )
            .child(
                ui::field()
                    .flex_1()
                    .min_w(rems(180. / 16.))
                    .child(Input::new(&self.name_input).appearance(false).small()),
            )
            .child(ui::tab_stop(
                ActionButton::new("name-cancel")
                    .small()
                    .ghost()
                    .label(language::text(cx, "profiles.cancel"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.name_mode = None;
                        cx.notify();
                    })),
            ))
            .child(ui::tab_stop(
                ActionButton::new("name-ok")
                    .small()
                    .icon(Icon::new(IconName::Check))
                    .label(language::text(cx, "profiles.name.ok"))
                    .disabled(self.busy)
                    .on_click(cx.listener(|this, _, window, cx| this.submit_name(window, cx))),
            ))
    }

    /// The list and the editor, side by side (`list_width`) or one of them.
    fn render_library(&mut self, list_width: Option<f32>, cx: &mut Context<Self>) -> AnyElement {
        let editing = self.library.editing && self.selected.is_some();
        h_flex()
            // Each pane scrolls inside the row's own height.
            .items_stretch()
            .flex_1()
            .min_h_0()
            .when(list_width.is_some() || !editing, |d| {
                d.child(self.render_profile_list(list_width, cx))
            })
            .when(list_width.is_some() || editing, |d| {
                d.child(self.render_editor(list_width.is_none(), cx))
            })
            .into_any_element()
    }
}

impl Render for ProfilesView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let list_width = library_list_width(self.screen_width(window));
        let ready = !self.loading && self.error.is_none();
        if ready && std::mem::take(&mut self.library.focus_search) {
            let (search, screen) = (self.profile_search.clone(), self.focus.clone());
            let listed = list_width.is_some() || !self.library.editing;
            // Once the field is drawn, and only if nothing else took it.
            window.defer(cx, move |window, cx| {
                if listed && screen.is_focused(window) {
                    search.update(cx, |search, cx| search.focus(window, cx));
                }
            });
        }
        let body = if self.loading {
            h_flex()
                .flex_1()
                .justify_center()
                .gap_2()
                .py_8()
                .text_sm()
                .text_color(ui::muted())
                .child(Spinner::new().small().color(ui::accent_icon()))
                .child(language::text(cx, "profiles.loading"))
                .into_any_element()
        } else if let Some(error) = &self.error {
            v_flex()
                .flex_1()
                .items_center()
                .justify_center()
                .gap_3()
                .p_8()
                .child(
                    div()
                        .text_sm()
                        .text_color(ui::danger())
                        .child(error.clone()),
                )
                .child(ui::tab_stop(
                    ActionButton::new("profiles-retry")
                        .small()
                        .icon(Icon::new(IconName::RefreshCw))
                        .label(language::text(cx, "profiles.retry"))
                        .on_click(cx.listener(|this, _, _, cx| this.reload(cx))),
                ))
                .into_any_element()
        } else {
            self.render_library(list_width, cx)
        };
        let (backdrop, panel) = ui::workspace_screen(None);
        backdrop.occlude().child(ui::pop_in(
            "profiles-screen",
            panel
                .relative()
                .max_w(rems(MAX_W / 16.))
                .max_h(rems(MAX_H / 16.))
                .child(self.measure(cx))
                .child(
                    v_flex()
                        .size_full()
                        .min_h_0()
                        .on_action(cx.listener(Self::on_escape))
                        .child(self.render_header(list_width.is_some(), cx))
                        .when_some(self.name_mode.filter(|_| ready), |d, mode| {
                            d.child(self.render_name(mode, cx))
                        })
                        .child(div().flex().flex_col().flex_1().min_h_0().child(body))
                        .children(self.render_confirm(cx))
                        .when(ready, |d| d.children(self.render_footer(cx)))
                        .focus_trap("profiles-focus", &self.focus),
                ),
        ))
    }
}
