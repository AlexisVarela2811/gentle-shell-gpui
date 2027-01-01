//! The permission mode chip and its picker.

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::popover::{Popover, PopoverState};
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::features::session::SessionView;
use crate::shared::language;
use crate::shared::ui;
use gentle_core::gentle_state::PermissionMode;
use pi_rpc::remote::relay::Agent;

impl SessionView {
    pub(crate) fn open_permission_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.set_model_picker(false, window, cx);
        self.live.effort_picker = false;
        self.live.review_picker = false;
        self.usage.context_details_open = false;
        self.usage.session_details_expanded = false;
        self.live.permission_picker = true;
        self.focus_composer(window, cx);
        cx.notify();
    }

    /// The mode this session ends up in. On a Shell that only takes one by
    /// restarting, the saved default; else its own.
    pub(in crate::features::session) fn mode_to_be(&self) -> Option<PermissionMode> {
        self.default_mode
            .filter(|_| self.agent.is_none() && self.permission.confirmed().mode.is_none())
            .or(self.mode)
    }

    pub(super) fn render_mode_picker(&self, cx: &mut Context<Self>) -> impl IntoElement {
        // The chip is this session's mode. Picking one switches it now over
        // Desktop RPC; on a Shell without it the backend restarts on the same
        // conversation, mid-turn once the turn ends, and the chip shows both
        // until then.
        let current = self.mode;
        let default = self.mode_to_be();
        // Antigravity never stops asking for some things, unless it starts
        // with a flag.
        let antigravity = self.agent == Some(Agent::Antigravity);
        let lacks = move |mode| antigravity && mode == PermissionMode::SuperYolo;
        let pending = default.filter(|d| current.is_some_and(|c| c != *d));
        let folder_edits = self.permission.confirmed().folder_edits;
        let (icon, color) = if folder_edits && current == Some(PermissionMode::Normal) {
            (IconName::FolderOpen, ui::warning())
        } else {
            mode_style(current)
        };
        let weak = cx.entity().downgrade();
        let permissions = language::text(cx, "session.permissions.title");
        let label = match (current, pending) {
            (Some(live), Some(next)) => format!(
                "{} → {}",
                language::text(cx, live.label_key()),
                language::text(cx, next.label_key())
            ),
            (Some(live), None) => language::text(cx, live.label_key()),
            (None, _) => permissions.clone(),
        };
        let tooltip = match (current, pending) {
            (Some(_), Some(next)) => {
                let switches = language::text(cx, "session.permissions.switch_soon");
                let when = language::text(cx, "session.permissions.switch_when");
                let next_name = language::text(cx, next.label_key());
                format!("{label} · {switches} {next_name} {when}")
            }
            _ => {
                let mode = language::text(cx, "session.permissions.tooltip");
                format!("{mode} {label}")
            }
        };
        let tooltip = if folder_edits {
            let grant = language::text(cx, "session.permissions.folder_edits");
            format!("{tooltip} · {grant}")
        } else {
            tooltip
        };
        let trigger = Button::new("mode-picker")
            .ghost()
            .xsmall()
            .rounded(px(999.))
            .icon(Icon::new(icon))
            .text_color(
                if !folder_edits && current == Some(PermissionMode::Normal) {
                    ui::faint()
                } else {
                    color
                },
            )
            .tooltip(tooltip);
        let toggle = weak.clone();
        Popover::new("mode-popover")
            .anchor(Anchor::BottomRight)
            .trigger(trigger)
            .open(self.live.permission_picker)
            .on_open_change(move |open, _, cx| {
                let _ = toggle.update(cx, |this, cx| {
                    this.live.permission_picker = *open;
                    if !*open {
                        this.live.escape_closed = Some(std::time::Instant::now());
                    }
                    cx.notify();
                });
            })
            .w(rems(340. / 16.))
            .appearance(false)
            .content(move |_, window, cx| {
                // ↑/↓ from the mode in force, Enter picks it, as a click.
                let start = PermissionMode::ALL
                    .iter()
                    .position(|mode| default == Some(*mode))
                    .unwrap_or(0);
                let keys = ui::PopoverKeys::new("mode-keys", start, window, cx);
                let cursor = keys.cursor(cx);
                let rows = PermissionMode::ALL
                    .into_iter()
                    .enumerate()
                    .map(|(i, mode)| {
                        let (icon, color) = mode_style(Some(mode));
                        let weak = weak.clone();
                        let is_current = default == Some(mode);
                        let lacks = lacks(mode);
                        let name = language::text(cx, mode.label_key());
                        let says = match lacks {
                            true => "session.permissions.mode_super_yolo_lacks",
                            false => mode.description_key(),
                        };
                        let says = language::text(cx, says);
                        h_flex()
                            .id(("mode", i))
                            .debug_selector(move || mode.id().into())
                            .role(Role::ListBoxOption)
                            .aria_label(match lacks {
                                true => format!("{name}. {says}"),
                                false => name.clone(),
                            })
                            .aria_selected(is_current)
                            // The keyboard's row, apart from the mode in force.
                            .when(i == cursor, |this| this.aria_active_descendant())
                            .relative()
                            .w_full()
                            .gap_3()
                            .px_2()
                            .py_2()
                            .rounded(rems(ui::ISLAND_ROW / 16.))
                            .map(|this| match lacks {
                                true => this.cursor_not_allowed().opacity(0.5),
                                false => this.cursor_pointer(),
                            })
                            .on_hover(keys.hover(i))
                            .when(i == cursor, |this| this.bg(ui::surface_hover()))
                            .child(
                                div()
                                    .size(rems(28. / 16.))
                                    .flex_shrink_0()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .rounded_lg()
                                    .bg(color.opacity(0.12))
                                    .child(Icon::new(icon).small().text_color(color)),
                            )
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .child(
                                        div()
                                            .text_size(rems(13. / 16.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(ui::fg())
                                            .child(name),
                                    )
                                    .child(
                                        div()
                                            .text_size(rems(12. / 16.))
                                            .text_color(ui::muted())
                                            .child(says),
                                    ),
                            )
                            .when(is_current, |this| {
                                this.child(
                                    Icon::new(IconName::Check)
                                        .small()
                                        .text_color(ui::accent_icon()),
                                )
                            })
                            .on_click(cx.listener(
                                move |state: &mut PopoverState, _, window, cx| {
                                    if lacks {
                                        return;
                                    }
                                    state.dismiss(window, cx);
                                    let _ = weak
                                        .update(cx, |this, cx| this.choose_mode(mode, window, cx));
                                },
                            ))
                            .test_support()
                    });
                // The list holds the keys' focus: a node with a role, so the
                // highlighted row can claim it (`aria_active_descendant`).
                let content = v_flex()
                    .id("mode-list")
                    .role(Role::ListBox)
                    .aria_label(permissions.clone())
                    .w_full()
                    .p(rems(6. / 16.))
                    .font_family(cx.theme().font_family.clone())
                    .child(
                        div()
                            .px_2()
                            .pt_1p5()
                            .pb_1()
                            .child(ui::section_label(permissions.clone())),
                    )
                    .when(folder_edits, |this| {
                        this.child(
                            div()
                                .w_full()
                                .min_w_0()
                                .whitespace_normal()
                                .px_2()
                                .text_size(rems(12. / 16.))
                                .text_color(ui::warning())
                                .child(language::text(cx, "session.permissions.folder_edits")),
                        )
                    })
                    .children(rows)
                    // The mode keeps its name when the model changes, and what
                    // it asks for doesn't stay the same.
                    .child(
                        div()
                            .debug_selector(|| "permissions-normal-by-agent".into())
                            .w_full()
                            .min_w_0()
                            .whitespace_normal()
                            .px_2()
                            .pt_1p5()
                            .text_size(rems(11. / 16.))
                            .text_color(ui::muted())
                            .child(language::text(cx, "session.permissions.normal_by_agent")),
                    )
                    .child(
                        div()
                            .px_2()
                            .pt_1p5()
                            .pb_1()
                            .text_size(rems(11. / 16.))
                            .text_color(ui::faint())
                            .child(match pending {
                                Some(next) => {
                                    let switches =
                                        language::text(cx, "session.permissions.switch_soon_start");
                                    let when =
                                        language::text(cx, "session.permissions.switch_when");
                                    let next_name = language::text(cx, next.label_key());
                                    format!("{switches} {next_name} {when}.")
                                }
                                None => language::text(cx, "session.permissions.applies_now"),
                            }),
                    );
                let pick = weak.clone();
                let content = keys.list(
                    content,
                    PermissionMode::ALL.len(),
                    move |i, state, window, cx| {
                        let mode = PermissionMode::ALL[i];
                        if lacks(mode) {
                            return;
                        }
                        state.dismiss(window, cx);
                        let _ = pick.update(cx, |this, cx| this.choose_mode(mode, window, cx));
                    },
                );
                ui::island(cx)
                    .w_full()
                    .child(ui::popover_in(
                        ElementId::Name("mode-popover-in".into()),
                        div().w_full().child(content),
                    ))
                    .into_any_element()
            })
    }
}

fn mode_style(mode: Option<PermissionMode>) -> (IconName, Hsla) {
    match mode {
        Some(PermissionMode::Normal) => (IconName::Shield, ui::muted()),
        Some(PermissionMode::Auto) => (IconName::Sparkles, ui::info()),
        Some(PermissionMode::Yolo) => (IconName::Zap, ui::warning()),
        Some(PermissionMode::SuperYolo) => (IconName::Flame, ui::danger()),
        None => (IconName::Shield, ui::faint()),
    }
}
