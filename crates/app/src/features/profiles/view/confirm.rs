//! The confirmation card: unsaved edits, Delete, Make default, and Gentle
//! Shell's own dialog for an `apply_profile`.

use crate::shared::button::ActionButton;
use gpui_kit::assets::IconName;
use gpui_kit::component::{Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::*;

use crate::features::profiles::{Confirm, ProfilesView};
use crate::shared::language;
use crate::shared::ui;
use crate::shared::ui::ScrollArea as _;

impl ProfilesView {
    pub(super) fn render_confirm(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let confirm = self.confirm.as_ref()?;
        let (title, lines, buttons): (String, Vec<String>, Vec<AnyElement>) = match confirm {
            Confirm::Unsaved(leave) => {
                let name = self.selected.clone().unwrap_or_default();
                let save_leave = leave.clone();
                let discard_leave = leave.clone();
                (
                    format!(
                        "\"{name}\"{}{} {}",
                        language::text(cx, "profiles.confirm.unsaved_mid"),
                        self.change_count(),
                        language::text(cx, "profiles.confirm.unsaved_edit")
                    ),
                    vec![language::text(cx, "profiles.confirm.unsaved_why")],
                    vec![
                        ActionButton::new("unsaved-discard")
                            .small()
                            .danger()
                            .icon(Icon::new(IconName::Trash))
                            .label(language::text(cx, "profiles.confirm.discard"))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.draft = this.stored.clone();
                                this.draft_mode = this.stored_mode;
                                this.draft_controlled = this.stored_controlled;
                                this.proceed(discard_leave.clone(), window, cx);
                            }))
                            .into_any_element(),
                        ActionButton::new("unsaved-save")
                            .small()
                            .primary()
                            .icon(Icon::new(IconName::Check))
                            .label(language::text(cx, "profiles.confirm.save_and_continue"))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let leave = save_leave.clone();
                                this.confirm = None;
                                this.save_then(cx, move |this, _, cx| {
                                    this.proceed_without_window(leave, cx)
                                });
                            }))
                            .into_any_element(),
                    ],
                )
            }
            Confirm::Delete(name) => {
                let target = name.clone();
                let models = self
                    .env
                    .as_ref()
                    .map(|e| e.models_path().display().to_string())
                    .unwrap_or_default();
                (
                    language::text(cx, "profiles.confirm.delete_title"),
                    vec![format!(
                        "{}{name}{}{models}{}",
                        language::text(cx, "profiles.confirm.delete_why_prefix"),
                        language::text(cx, "profiles.confirm.delete_why_mid"),
                        language::text(cx, "profiles.confirm.delete_why_suffix")
                    )],
                    vec![
                        ActionButton::new("delete-ok")
                            .small()
                            .danger()
                            .icon(Icon::new(IconName::Trash))
                            .label(language::text(cx, "profiles.confirm.delete_ok"))
                            .on_click(
                                cx.listener(move |this, _, _, cx| this.delete(target.clone(), cx)),
                            )
                            .into_any_element(),
                    ],
                )
            }
            Confirm::MakeDefault(plan) => {
                let confirmed_plan = plan.clone();
                (
                    plan.title.clone(),
                    plan.lines.clone(),
                    vec![
                        ActionButton::new("default-ok")
                            .small()
                            .primary()
                            .icon(Icon::new(if plan.pinned {
                                IconName::GitBranch
                            } else {
                                IconName::Star
                            }))
                            .label(if plan.pinned {
                                language::text(cx, "profiles.confirm.pin_this_clone")
                            } else {
                                language::text(cx, "profiles.confirm.apply")
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.confirm = None;
                                this.make_default(confirmed_plan.clone(), cx);
                            }))
                            .into_any_element(),
                    ],
                )
            }
            Confirm::ReplaceImport(export) => {
                let import = export.clone();
                (
                    language::text(cx, "profiles.confirm.replace_title"),
                    vec![format!(
                        "{}{}{}",
                        language::text(cx, "profiles.confirm.replace_why_prefix"),
                        export.name,
                        language::text(cx, "profiles.confirm.replace_why_suffix")
                    )],
                    vec![
                        ActionButton::new("import-replace")
                            .small()
                            .danger()
                            .icon(Icon::new(IconName::Download))
                            .label(language::text(cx, "profiles.confirm.replace_ok"))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.add_import(import.clone(), cx)
                            }))
                            .into_any_element(),
                    ],
                )
            }
            // Gentle Shell's title and message, exactly as it sent them: the
            // token it resends is bound to this text.
            Confirm::ApplyProfile {
                title,
                message,
                retry,
            } => {
                let retry = retry.clone();
                (
                    title.clone(),
                    message.lines().map(str::to_string).collect(),
                    vec![
                        ActionButton::new("apply-ok")
                            .small()
                            .primary()
                            .icon(Icon::new(IconName::Star))
                            .label(language::text(cx, "profiles.confirm.apply"))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.confirm = None;
                                this.shell_apply(retry.clone(), cx);
                            }))
                            .into_any_element(),
                    ],
                )
            }
        };
        let icon = match confirm {
            Confirm::MakeDefault(_) | Confirm::ApplyProfile { .. } => {
                Icon::new(IconName::Star).text_color(ui::accent())
            }
            Confirm::Unsaved(_) => Icon::new(IconName::TriangleAlert).text_color(ui::warning()),
            Confirm::Delete(_) => Icon::new(IconName::Trash).text_color(ui::danger()),
            Confirm::ReplaceImport(_) => Icon::new(IconName::Download).text_color(ui::warning()),
        };
        Some(
            ui::pop_in(
                "profiles-confirm",
                v_flex()
                    .mx_4()
                    .mb_3()
                    .p_4()
                    .gap_2()
                    .rounded_xl()
                    .border_1()
                    .border_color(ui::border_strong())
                    .bg(ui::raised())
                    .shadow_lg()
                    .child(
                        h_flex().gap_2().child(icon.small().flex_shrink_0()).child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_sm()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(ui::fg())
                                .child(title),
                        ),
                    )
                    .child(
                        div()
                            .id("confirm-lines")
                            .max_h(rems(160. / 16.))
                            .scroll_y()
                            .child(
                                v_flex().gap_0p5().children(
                                    lines
                                        .into_iter()
                                        .map(|l| div().text_xs().text_color(ui::muted()).child(l)),
                                ),
                            ),
                    )
                    .child(
                        h_flex()
                            .pt_1()
                            .gap_2()
                            .flex_wrap()
                            .justify_end()
                            .child(
                                ActionButton::new("confirm-cancel")
                                    .small()
                                    .label(language::text(cx, "profiles.confirm.cancel"))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.confirm = None;
                                        cx.notify();
                                    })),
                            )
                            .children(buttons),
                    ),
            )
            .into_any_element(),
        )
    }
}
