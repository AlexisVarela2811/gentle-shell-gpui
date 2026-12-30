//! The profile list: search, makers, the profiles in use and the groups.

use crate::shared::button::ActionButton;
use gentle_core::profiles::{
    GroupRow, LibraryRow, PinRead, Routing, maker_name, makers, parse_model_ref,
};
use gpui_kit::assets::IconName;
use gpui_kit::component::input::Input;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{Icon, Selectable as _, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::features::profiles::row::{AccountTone, RowMarks, row_marks};
use crate::features::profiles::{Leave, ProfilesView};
use crate::shared::language;
use crate::shared::ui;

/// The model a profile's orchestrator runs on, without its provider.
fn model_name(config: &Routing) -> Option<String> {
    let model = config.orchestrator()?.model.clone()?;
    Some(parse_model_ref(&model).map_or(model, |(_, id)| id))
}

impl ProfilesView {
    pub(in crate::features::profiles) fn marks(&self, name: &str) -> RowMarks {
        let declared = match self.pin.as_ref().map(|pin| &pin.repo) {
            Some(PinRead::Valid(declared)) => declared == name,
            _ => false,
        };
        row_marks(
            declared,
            self.pin_winner().as_deref() == Some(name),
            self.in_session.as_deref() == Some(name),
            self.file.active.as_deref() == Some(name),
            self.claude_accounts.as_ref(),
            name,
        )
    }

    /// Where a profile is in use, one tag each.
    pub(in crate::features::profiles) fn tags(marks: &RowMarks, cx: &App) -> Vec<(String, Hsla)> {
        [
            (
                marks.in_session,
                "profiles.chip.this_session",
                ui::success(),
            ),
            (marks.active, "profiles.chip.default", ui::accent()),
            (marks.pinned, "profiles.chip.this_repo", ui::warning()),
            (marks.declared, "profiles.chip.declared", ui::info()),
        ]
        .into_iter()
        .filter(|(on, ..)| *on)
        .map(|(_, key, color)| (language::text(cx, key), color))
        .collect()
    }

    /// The Claude account a profile is bound to: what it says and its color.
    pub(in crate::features::profiles) fn account(
        marks: &RowMarks,
        cx: &App,
    ) -> Option<(String, Hsla)> {
        let account = marks.account.as_ref()?;
        let text = account.description(
            &language::text(cx, "profiles.list.claude_account"),
            &language::text(cx, "profiles.chip.account_missing"),
        );
        let color = match account.tone {
            AccountTone::Muted => ui::muted(),
            AccountTone::Warning => ui::warning(),
        };
        Some((text, color))
    }

    fn render_search(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let searching = !self.profile_search.read(cx).value().is_empty();
        ui::field()
            .w_full()
            // The field's own Cut/Copy/Paste menu is the only one.
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
            .child(Icon::new(IconName::Search).small().text_color(ui::faint()))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(Input::new(&self.profile_search).appearance(false).small()),
            )
            .when(searching, |d| {
                d.child(ui::tab_stop(
                    ActionButton::new("profiles-search-clear")
                        .ghost()
                        .xsmall()
                        .icon(Icon::new(IconName::X))
                        .tooltip(language::text(cx, "profiles.list.search_clear"))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.profile_search.update(cx, |search, cx| {
                                search.set_value("", window, cx);
                                search.focus(window, cx);
                            });
                            cx.notify();
                        })),
                ))
            })
    }

    /// The makers behind the listed profiles; one filters by it, again shows
    /// every one. A list with a single maker has nothing to filter.
    fn render_makers(&self, cx: &mut Context<Self>) -> Option<Div> {
        let makers = makers(&self.file.profiles);
        (makers.len() > 1).then(|| {
            h_flex()
                .gap_1()
                .flex_wrap()
                .children(makers.into_iter().enumerate().map(|(ix, (maker, count))| {
                    let on = self.library.maker == Some(maker);
                    ui::tab_stop(
                        ActionButton::new(("profiles-maker", ix))
                            .xsmall()
                            .selected(on)
                            .label(format!("{} {count}", maker_name(maker)))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.library.maker = (!on).then_some(maker);
                                cx.notify();
                            })),
                    )
                }))
        })
    }

    pub(in crate::features::profiles) fn render_heading(
        title: String,
        count: Option<usize>,
    ) -> Div {
        h_flex()
            .w_full()
            .gap_1p5()
            .px_2()
            .pt_2()
            .pb_1()
            .child(ui::section_label(title))
            .children(count.map(|count| {
                div()
                    .text_xs()
                    .text_color(ui::faint())
                    .child(count.to_string())
            }))
    }

    pub(in crate::features::profiles) fn group_title(group: &GroupRow, cx: &App) -> String {
        match &group.word {
            Some(word) => word.clone(),
            None if group.folds => language::text(cx, "profiles.list.others"),
            None => language::text(cx, "profiles.list.all"),
        }
    }

    /// What follows a profile's name in a list: where it is in use, or else
    /// the model of its orchestrator.
    pub(in crate::features::profiles) fn render_detail(
        tags: Vec<(String, Hsla)>,
        config: &Routing,
    ) -> Option<Div> {
        if !tags.is_empty() {
            return Some(
                h_flex()
                    .flex_none()
                    .gap_1()
                    .children(tags.into_iter().map(|(tag, color)| ui::chip(tag, color))),
            );
        }
        model_name(config).map(|model| {
            div()
                .max_w(relative(0.5))
                .truncate()
                .font_family(ui::mono())
                .text_size(ui::code_rems(11.))
                .text_color(ui::faint())
                .child(model)
        })
    }

    fn render_group(
        &self,
        ix: usize,
        group: GroupRow,
        stop: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let title = Self::group_title(&group, cx);
        let heading = Self::render_heading(title.clone(), Some(group.count));
        let row = LibraryRow::Group(group.clone());
        let Some(key) = self.row_key(&row) else {
            return heading.into_any_element();
        };
        let open = group.open;
        heading
            .id(("profile-group", ix))
            .role(Role::Button)
            .aria_label(format!("{title}, {}", group.count))
            .aria_expanded(open)
            .track_focus(&self.library.row_focus(&key, cx).tab_index(0).tab_stop(stop))
            .rounded_md()
            .border_1()
            .border_color(gpui_kit::transparent_black())
            .focus_visible(|s| s.border_color(ui::petal()))
            .cursor_pointer()
            .hover(|s| s.bg(ui::surface_hover()))
            .on_click(cx.listener(move |this, _, _, cx| this.fold(group.word.clone(), open, cx)))
            .child(div().flex_1())
            .child(
                Icon::new(if open {
                    IconName::ChevronDown
                } else {
                    IconName::ChevronRight
                })
                .xsmall()
                .text_color(ui::faint()),
            )
            .test_support()
            .into_any_element()
    }

    fn render_profile(&self, ix: usize, stop: bool, cx: &mut Context<Self>) -> AnyElement {
        let (name, config) = &self.file.profiles[ix];
        let selected = self.selected.as_deref() == Some(name.as_str());
        let marks = self.marks(name);
        let tags = Self::tags(&marks, cx);
        let account = Self::account(&marks, cx);
        let spoken = std::iter::once(name.clone())
            .chain(tags.iter().map(|(tag, _)| tag.clone()))
            .chain(account.iter().map(|(text, _)| text.clone()))
            .collect::<Vec<_>>()
            .join(", ");
        let key = self.row_key(&LibraryRow::Profile(ix)).unwrap_or_default();
        let target = name.clone();
        h_flex()
            .id(("profile", ix))
            .role(Role::Tab)
            .aria_label(spoken)
            .aria_selected(selected)
            .track_focus(&self.library.row_focus(&key, cx).tab_index(0).tab_stop(stop))
            .w_full()
            // Several tags go under a name they leave no room for; a model
            // shares its line.
            .when(!tags.is_empty(), |d| d.flex_wrap())
            .gap_x_2()
            .gap_y_1()
            .px_2()
            .py(rems(5. / 16.))
            .rounded_md()
            .border_1()
            .border_color(gpui_kit::transparent_black())
            .focus_visible(|s| s.border_color(ui::petal()))
            .cursor_pointer()
            .hover(|s| s.bg(ui::surface_hover()))
            .when(selected, |d| d.bg(ui::accent().opacity(0.12)))
            .on_click(cx.listener(move |this, _, window, cx| {
                if this.selected.as_deref() == Some(target.as_str()) {
                    this.library.editing = true;
                    cx.notify();
                } else {
                    this.leave(Leave::Switch(target.clone()), window, cx);
                }
            }))
            .child(
                div()
                    .flex_1()
                    .min_w(rems(96. / 16.))
                    .truncate()
                    .text_sm()
                    .text_color(if selected { ui::fg() } else { ui::muted() })
                    .when(selected, |d| d.font_weight(FontWeight::SEMIBOLD))
                    .child(name.clone()),
            )
            .children(account.map(|(_, color)| {
                Icon::new(IconName::User)
                    .xsmall()
                    .flex_none()
                    .text_color(color)
            }))
            .children(Self::render_detail(tags, config))
            .test_support()
            .into_any_element()
    }

    fn render_no_match(&self, cx: &mut Context<Self>) -> Div {
        v_flex()
            .items_center()
            .px_2()
            .py_8()
            .gap_2()
            .child(Icon::new(IconName::Search).text_color(ui::faint()))
            .child(
                div()
                    .text_sm()
                    .text_color(ui::muted())
                    .child(language::text(cx, "profiles.list.no_match")),
            )
            .child(ui::tab_stop(
                ActionButton::new("profiles-show-all")
                    .small()
                    .label(
                        language::text(cx, "profiles.list.show_all")
                            .replace("{n}", &self.file.profiles.len().to_string()),
                    )
                    .on_click(cx.listener(|this, _, window, cx| this.show_all(window, cx))),
            ))
    }

    /// The list, `width` wide (px at 100 %) beside the editor, or as wide as
    /// the screen.
    pub(super) fn render_profile_list(
        &mut self,
        width: Option<f32>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let rows = self.rows(cx);
        let shown = |row: &LibraryRow| {
            matches!(row, LibraryRow::Profile(ix)
            if self.selected.as_deref() == Some(self.file.profiles[*ix].0.as_str()))
        };
        // Tab stops once in the list, on the shown profile; the arrows move
        // from there.
        let stop = rows
            .iter()
            .position(shown)
            .or_else(|| rows.iter().position(|row| self.row_key(row).is_some()));
        if !std::mem::replace(&mut self.library.revealed, true)
            && let Some(at) = rows.iter().position(|row| {
                matches!(row, LibraryRow::Profile(ix)
                    if self.selected.as_deref() == Some(self.file.profiles[*ix].0.as_str()))
            })
        {
            self.library.scroll.scroll_to_item(at);
        }
        let total = self.file.profiles.len();
        let searching =
            self.library.maker.is_some() || !self.profile_search.read(cx).value().trim().is_empty();
        let matches = rows
            .iter()
            .filter(|row| matches!(row, LibraryRow::Profile(_)))
            .count();
        let empty = rows.is_empty() && total > 0;
        let drawn: Vec<AnyElement> = rows
            .into_iter()
            .enumerate()
            .map(|(at, row)| match row {
                LibraryRow::InUse => {
                    Self::render_heading(language::text(cx, "profiles.list.in_use"), None)
                        .into_any_element()
                }
                LibraryRow::Group(group) => self.render_group(at, group, stop == Some(at), cx),
                LibraryRow::Profile(ix) => self.render_profile(ix, stop == Some(at), cx),
            })
            .collect();
        v_flex()
            .map(|d| match width {
                Some(width) => d.w(rems(width / 16.)).flex_none(),
                None => d.flex_1().min_w_0(),
            })
            .h_full()
            .min_h_0()
            .debug_selector(|| "profiles-list-pane".into())
            .bg(ui::surface())
            .child(
                v_flex()
                    .flex_none()
                    .px_3()
                    .pt_4()
                    .pb_2()
                    .gap_2()
                    .child(self.render_search(cx))
                    .children(self.render_makers(cx))
                    .when(searching && !empty, |d| {
                        d.child(
                            div()
                                .id("profiles-matches")
                                .role(Role::Status)
                                .text_xs()
                                .text_color(ui::muted())
                                .child(
                                    language::text(cx, "profiles.list.matches")
                                        .replace("{n}", &matches.to_string())
                                        .replace("{total}", &total.to_string()),
                                ),
                        )
                    }),
            )
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .child(
                        v_flex()
                            .id("profiles-list")
                            .role(Role::TabList)
                            .aria_label(language::text(cx, "profiles.list.title"))
                            .size_full()
                            .overflow_y_scroll()
                            .track_scroll(&self.library.scroll)
                            .px_2()
                            .pb_2()
                            .gap_0p5()
                            .on_key_down(cx.listener(Self::list_key))
                            .children(drawn.into_iter().map(|row| div().flex_none().child(row)))
                            .when(empty, |d| d.child(self.render_no_match(cx))),
                    )
                    .vertical_scrollbar(&self.library.scroll),
            )
    }
}
