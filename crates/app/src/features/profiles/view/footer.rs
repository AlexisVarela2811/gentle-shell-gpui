//! The footer: the status line, and the unsaved edits with Discard and Save.
//! With neither it isn't there.

use crate::shared::button::ActionButton;
use gpui_kit::assets::IconName;
use gpui_kit::component::{Icon, Sizable as _, h_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::features::profiles::{ProfilesView, Tone};
use crate::shared::language;
use crate::shared::ui;

impl ProfilesView {
    /// How the last action went, in one line.
    pub(in crate::features::profiles) fn render_status(&self) -> Option<Stateful<Div>> {
        self.status.as_ref().map(|(message, tone)| {
            let (icon, color) = match tone {
                Tone::Info => (IconName::Info, ui::muted()),
                Tone::Good => (IconName::CircleCheck, ui::success()),
                Tone::Warn => (IconName::TriangleAlert, ui::warning()),
                Tone::Bad => (IconName::CircleAlert, ui::danger()),
            };
            h_flex()
                .id("profiles-status")
                .role(Role::Status)
                .aria_label(SharedString::from(message.clone()))
                .flex_1()
                .min_w(rems(200. / 16.))
                .gap_2()
                .items_start()
                .text_xs()
                .text_color(color)
                .child(Icon::new(icon).xsmall().flex_shrink_0().mt(px(1.)))
                .child(div().flex_1().min_w_0().child(message.clone()))
        })
    }

    pub(super) fn render_footer(&self, cx: &mut Context<Self>) -> Option<Div> {
        let unsaved = self.change_count();
        if unsaved == 0 && self.status.is_none() {
            return None;
        }
        let status = self.render_status();
        let count = match unsaved {
            1 => language::text(cx, "profiles.footer.unsaved_one"),
            _ => language::text(cx, "profiles.footer.unsaved").replace("{n}", &unsaved.to_string()),
        };
        Some(
            h_flex()
                .flex_none()
                .px_4()
                .py_3()
                .gap_2()
                .flex_wrap()
                .border_t_1()
                .border_color(ui::border())
                .children(status)
                .when(self.sign_in, |d| {
                    d.child(ui::tab_stop(
                        ActionButton::new("profiles-sign-in")
                            .small()
                            .icon(Icon::new(IconName::LogIn))
                            .label(language::text(cx, "profiles.footer.sign_in"))
                            .on_click(cx.listener(|this, _, _, cx| this.press_sign_in(cx))),
                    ))
                })
                .when(unsaved > 0, |d| {
                    d.child(
                        h_flex()
                            .ml_auto()
                            .gap_2()
                            .child(ui::chip(count, ui::warning()))
                            .child(ui::tab_stop(
                                ActionButton::new("discard")
                                    .small()
                                    .label(language::text(cx, "profiles.confirm.discard"))
                                    .disabled(self.busy)
                                    .on_click(cx.listener(|this, _, _, cx| this.discard(cx))),
                            ))
                            .child(ui::tab_stop(
                                ActionButton::new("save")
                                    .small()
                                    .primary()
                                    .icon(Icon::new(IconName::Check))
                                    .label(language::text(cx, "profiles.footer.save"))
                                    .disabled(self.busy)
                                    .on_click(cx.listener(|this, _, _, cx| this.save(cx))),
                            )),
                    )
                }),
        )
    }
}
