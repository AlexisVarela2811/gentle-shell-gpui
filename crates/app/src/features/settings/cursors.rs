//! Agent pointers in Configuration → Theme. The library owns the live settings and previews.
use gentle_core::cursor::Settings;
use gpui_kit::assets::IconName;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::{Icon, h_flex};
use gpui_kit::*;

use super::SettingsView;
use super::layout::{Tone, note, section_described, setting, switch};
use crate::features::cursors;
use crate::shared::{button::ActionButton, language::text, ui};

fn change(cx: &mut App, edit: impl FnOnce(&mut Settings)) {
    let mut settings = cursors::settings(cx);
    edit(&mut settings);
    cursors::save(settings, cx);
}

impl SettingsView {
    pub(super) fn cursor_section(&self, cx: &mut Context<Self>) -> Div {
        let settings = cursors::settings(cx);
        let choices = cursors::choices(cx);
        let speed = (settings.speed * 100.).round() as i32;
        let opacity = (settings.opacity * 100.).round() as i32;
        section_described(
            IconName::MousePointer2,
            text(cx, "settings.appearance.cursors.title"),
            text(cx, "settings.appearance.cursors.description"),
        )
        .child(setting(
            text(cx, "settings.appearance.cursors.default"),
            None,
            h_flex()
                .flex_wrap()
                .max_w_full()
                .gap_2()
                .child(picker(None, Some(&settings.selected), &choices, cx))
                .child(
                    ActionButton::new("cursor-import")
                        .small()
                        .secondary()
                        .label(text(cx, "settings.appearance.cursors.import"))
                        .on_click(cx.listener(|_, _, _, cx| {
                            let prompt = text(cx, "settings.appearance.cursors.prompt");
                            let paths = cx.prompt_for_paths(PathPromptOptions {
                                files: true,
                                directories: false,
                                multiple: false,
                                prompt: Some(prompt.into()),
                            });
                            cx.spawn(async move |this, cx| {
                                if let Ok(Ok(Some(mut paths))) = paths.await
                                    && let Some(path) = paths.pop()
                                {
                                    let _ = this.update(cx, |_, cx| cursors::import(path, cx));
                                }
                            })
                            .detach();
                        })),
                ),
        ))
        .children(cursors::import_error(cx).map(|error| note(Tone::Danger, error)))
        .child(stepper(
            "cursor-size",
            text(cx, "settings.appearance.cursors.size"),
            format!("{} px", settings.size),
            (settings.size > 20, settings.size < 80),
            |s, direction| s.size = s.size.saturating_add_signed(direction * 2),
            cx,
        ))
        .child(stepper(
            "cursor-speed",
            text(cx, "settings.appearance.cursors.speed"),
            format!("{speed}%"),
            (speed > 50, speed < 200),
            |s, direction| s.speed = ((s.speed * 100.).round() + direction as f32 * 10.) / 100.,
            cx,
        ))
        .child(stepper(
            "cursor-opacity",
            text(cx, "settings.appearance.cursors.opacity"),
            format!("{opacity}%"),
            (opacity > 20, opacity < 100),
            |s, direction| s.opacity = ((s.opacity * 100.).round() + direction as f32 * 5.) / 100.,
            cx,
        ))
        .child(setting(
            text(cx, "settings.appearance.cursors.trail"),
            None,
            switch("cursor-trail", settings.trail, |on, _, cx| {
                change(cx, |s| s.trail = *on)
            }),
        ))
        .children(cursors::agents(cx).into_iter().map(|(id, name)| {
            let selected = settings.agents.get(&id).map(String::as_str);
            setting(name, None, picker(Some(id), selected, &choices, cx))
        }))
    }
}

fn picker(
    agent: Option<String>,
    selected: Option<&str>,
    choices: &[(String, String)],
    cx: &App,
) -> Div {
    let label = match selected {
        Some(id) => choices
            .iter()
            .find(|(key, _)| key == id)
            .map_or_else(|| id.to_owned(), |(_, name)| name.clone()),
        None => text(cx, "settings.appearance.cursors.inherit"),
    };
    let id = agent.as_ref().map_or_else(
        || "cursor-default".to_owned(),
        |id| format!("cursor-agent-{id}"),
    );
    h_flex()
        .gap_2()
        .max_w_full()
        .min_w_0()
        .children(selected.map(|selected_id| {
            div().size(rems(48. / 16.)).flex_none().children(
                cursors::preview(selected_id, cx)
                    .map(|frame| img(frame).id(format!("{id}-preview")).size_full()),
            )
        }))
        .child(
            div().min_w_0().w(rems(180. / 16.)).max_w_full().child(
                ActionButton::new(id)
                    .small()
                    .secondary()
                    .w_full()
                    .dropdown_caret(true)
                    .tooltip(label.clone())
                    .label(label)
                    .dropdown_menu(move |mut menu, _, cx| {
                        let settings = cursors::settings(cx);
                        let selected = if let Some(agent) = &agent {
                            let agent = agent.clone();
                            let selected = settings.agents.get(&agent);
                            menu = menu.item(
                                PopupMenuItem::new(text(cx, "settings.appearance.cursors.inherit"))
                                    .checked(selected.is_none())
                                    .on_click(move |_, _, cx| {
                                        change(cx, |s| {
                                            s.agents.remove(&agent);
                                        })
                                    }),
                            );
                            selected
                        } else {
                            Some(&settings.selected)
                        };
                        for (id, name) in cursors::choices(cx) {
                            let agent = agent.clone();
                            menu = menu.item(
                                PopupMenuItem::new(name)
                                    .checked(selected == Some(&id))
                                    .on_click(move |_, _, cx| {
                                        change(cx, |s| {
                                            if let Some(agent) = &agent {
                                                s.agents.insert(agent.clone(), id.clone());
                                            } else {
                                                s.selected = id.clone();
                                            }
                                        })
                                    }),
                            );
                        }
                        menu
                    }),
            ),
        )
}

fn stepper(
    id: &'static str,
    label: String,
    value: String,
    enabled: (bool, bool),
    edit: fn(&mut Settings, i32),
    cx: &App,
) -> Div {
    let button = |direction, icon, action: String, enabled: bool| {
        ActionButton::new(format!("{id}-{direction}"))
            .xsmall()
            .ghost()
            .icon(Icon::new(icon))
            .disabled(!enabled)
            .tooltip(format!("{action}: {label}"))
            .on_click(move |_, _, cx| change(cx, |s| edit(s, direction)))
    };
    let control = h_flex()
        .gap_1()
        .p_0p5()
        .rounded_lg()
        .bg(ui::well())
        .child(button(
            -1,
            IconName::Minus,
            text(cx, "settings.appearance.cursors.less"),
            enabled.0,
        ))
        .child(
            div()
                .w(rems(48. / 16.))
                .text_center()
                .text_size(ui::code_rems(13.))
                .font_family(ui::mono())
                .text_color(ui::fg())
                .child(value),
        )
        .child(button(
            1,
            IconName::Plus,
            text(cx, "settings.appearance.cursors.more"),
            enabled.1,
        ));
    setting(label, None, control)
}
