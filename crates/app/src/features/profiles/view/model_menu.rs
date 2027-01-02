//! A row's model picker: a searchable list of the models Pi
//! knows, grouped by provider, in an island like the composer's picker, with
//! ↑/↓/Enter/Esc.

use std::rc::Rc;

use crate::shared::button::ActionButton;
use gentle_core::profiles::{ModelChoice, Shared, normalize_model_id};
use gpui_kit::assets::IconName;
use gpui_kit::base::A11yDisabledExt as _;
use gpui_kit::component::popover::Popover;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::features::profiles::ProfilesView;
use crate::features::profiles::draft::can_review;
use crate::shared::language;
use crate::shared::ui;

/// What a row of the picker sets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Pick {
    /// No model of its own (leave untouched / inherit).
    Inherit,
    /// `models[i]`.
    Model(usize),
    /// Type a model id.
    Custom,
}

/// A line of the list: a provider heading, why its models are off, something
/// to pick, or `models[i]`, which can't be.
enum Row {
    Provider(String),
    NoReviews,
    Pick(Pick),
    Off(usize),
}

impl ProfilesView {
    /// The list for the current search: the inherit choice (only while not
    /// searching), the matching models under their provider (in a row of
    /// reviews, those that can't do them off, under why), then the custom id.
    fn model_rows(&self, key: &str, cx: &App) -> Vec<Row> {
        let query = self.model_search.read(cx).value().to_string();
        let mut rows = Vec::new();
        if query.trim().is_empty() {
            rows.push(Row::Pick(Pick::Inherit));
        }
        let mut provider: Option<&str> = None;
        let only_reviews = self.only_reviews(key);
        for (i, model) in self.models.iter().enumerate() {
            let route = model.route_id();
            let found = model.matches(&query)
                || (language::provider_name(cx, &model.provider).to_lowercase())
                    .contains(&query.trim().to_lowercase());
            if !found || normalize_model_id(&route).is_none() {
                continue;
            }
            let off = only_reviews && !can_review(&route);
            if provider != Some(model.provider.as_str()) {
                provider = Some(&model.provider);
                rows.push(Row::Provider(model.provider.clone()));
                if off {
                    rows.push(Row::NoReviews);
                }
            }
            rows.push(if off {
                Row::Off(i)
            } else {
                Row::Pick(Pick::Model(i))
            });
        }
        rows.push(Row::Pick(Pick::Custom));
        rows
    }

    /// What the picker of row `key` offers: headings, routes and choices.
    #[cfg(test)]
    pub(in crate::features::profiles) fn offered(&self, key: &str, cx: &App) -> Vec<String> {
        let rows = self.model_rows(key, cx).into_iter();
        rows.map(|row| match row {
            Row::Provider(provider) => format!("# {}", language::provider_name(cx, &provider)),
            Row::NoReviews => "! reviews".into(),
            Row::Off(i) => format!("- {}", self.models[i].route_id()),
            Row::Pick(Pick::Model(i)) => self.models[i].route_id(),
            Row::Pick(pick) => format!("{pick:?}"),
        })
        .collect()
    }

    fn picks(rows: &[Row]) -> Vec<Pick> {
        rows.iter()
            .filter_map(|row| match row {
                Row::Pick(pick) => Some(*pick),
                Row::Provider(_) | Row::NoReviews | Row::Off(_) => None,
            })
            .collect()
    }

    /// Open the picker on route `key` (closing any other), or close it.
    pub(in crate::features::profiles) fn set_model_menu(
        &mut self,
        key: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.model_menu == key {
            return;
        }
        self.model_menu = key.clone();
        if let Some(key) = key {
            self.model_search.update(cx, |state, cx| {
                state.set_value("", window, cx);
                state.focus(window, cx);
            });
            // Start on the row's own model, so Enter keeps it.
            let current = self.row_model(&key);
            let rows = self.model_rows(&key, cx);
            let picks = Self::picks(&rows);
            self.model_cursor = picks
                .iter()
                .position(|pick| match (pick, &current) {
                    (Pick::Inherit, Shared::Same(None)) => true,
                    (Pick::Model(i), Shared::Same(Some(id))) => self.models[*i].route_id() == *id,
                    _ => false,
                })
                .unwrap_or(0);
            self.scroll_to_cursor(&rows);
        }
        cx.notify();
    }

    /// The models there are to pick from are `models` now. The open picker keeps
    /// the highlight on what it was on: Enter picks what is highlighted.
    pub(crate) fn set_models(&mut self, models: Vec<ModelChoice>, cx: &mut Context<Self>) {
        if *self.models == models {
            return;
        }
        let highlighted = self.model_menu.clone().and_then(|key| {
            let picks = Self::picks(&self.model_rows(&key, cx));
            Some((key, *picks.get(self.model_cursor)?))
        });
        let before = std::mem::replace(&mut self.models, Rc::new(models));
        if let Some((key, was)) = highlighted {
            let rows = self.model_rows(&key, cx);
            let same = |now: &Pick| match (*now, was) {
                (Pick::Model(now), Pick::Model(was)) => {
                    self.models[now].route_id() == before[was].route_id()
                }
                (now, was) => now == was,
            };
            self.model_cursor = Self::picks(&rows).iter().position(same).unwrap_or(0);
            self.scroll_to_cursor(&rows);
        }
        cx.notify();
    }

    fn scroll_to_cursor(&self, rows: &[Row]) {
        let mut seen = 0;
        for (index, row) in rows.iter().enumerate() {
            if let Row::Pick(_) = row {
                if seen == self.model_cursor {
                    self.model_scroll.scroll_to_item(index);
                    return;
                }
                seen += 1;
            }
        }
    }

    /// ↑/↓/Enter/Esc while the model picker is open; Esc for the effort menu.
    pub(in crate::features::profiles) fn model_menu_key(
        &mut self,
        keystroke: &Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.effort_menu.is_some() && keystroke.key == "escape" {
            self.effort_menu = None;
            cx.notify();
            return true;
        }
        let Some(key) = self.model_menu.clone() else {
            return false;
        };
        let m = &keystroke.modifiers;
        if m.platform || m.control || m.alt {
            return false;
        }
        let rows = self.model_rows(&key, cx);
        let picks = Self::picks(&rows);
        let n = picks.len();
        let cursor = self.model_cursor.min(n.saturating_sub(1));
        match keystroke.key.as_str() {
            "up" | "down" => {
                self.model_cursor = if keystroke.key == "up" {
                    (cursor + n - 1) % n
                } else {
                    (cursor + 1) % n
                };
                self.scroll_to_cursor(&rows);
            }
            "enter" => {
                if let Some(pick) = picks.get(cursor) {
                    self.choose(&key, *pick, window, cx);
                }
            }
            "escape" => self.set_model_menu(None, window, cx),
            _ => return false,
        }
        cx.notify();
        true
    }

    fn choose(&mut self, key: &str, pick: Pick, window: &mut Window, cx: &mut Context<Self>) {
        self.set_model_menu(None, window, cx);
        match pick {
            Pick::Inherit => self.set_model(key, None, cx),
            Pick::Model(i) => {
                let id = normalize_model_id(&self.models[i].route_id());
                // An agent of the row may still have another.
                let set = self
                    .target_keys(key)
                    .iter()
                    .all(|key| self.draft.get(key).and_then(|e| e.model.as_ref()) == id.as_ref());
                if id.is_some() && !set {
                    self.set_model(key, id, cx);
                }
            }
            Pick::Custom => self.open_custom(key, window, cx),
        }
    }

    /// The picker for route `key`, opened from `trigger`.
    pub(super) fn render_model_menu(
        &self,
        key: &str,
        trigger: ActionButton,
        inherit: String,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let weak = cx.entity().downgrade();
        let open = self.model_menu.as_deref() == Some(key);
        // `None` when the agents differ: then no row is the chosen one.
        let current = match self.row_model(key) {
            Shared::Same(model) => Some(model),
            Shared::Mixed => None,
        };
        // Only the open picker builds its rows.
        let rows = if open {
            self.model_rows(key, cx)
        } else {
            Vec::new()
        };
        let cursor = self.model_cursor;
        let models = self.models.clone();
        let search = self.model_search.clone();
        let scroll = self.model_scroll.clone();
        let key = key.to_string();
        let toggle_key = key.clone();
        let toggle = weak.clone();

        Popover::new(SharedString::from(format!("model-menu-{key}")))
            .anchor(Anchor::TopLeft)
            .trigger(trigger)
            .open(open)
            .track_focus(&self.model_search.focus_handle(cx))
            .on_open_change(move |open, window, cx| {
                let key = open.then(|| toggle_key.clone());
                let _ = toggle.update(cx, |this, cx| this.set_model_menu(key, window, cx));
            })
            .w(rems(420. / 16.))
            .appearance(false)
            .content(move |_, _, cx| {
                let mut list = v_flex()
                    .id("model-menu-list")
                    .max_h(rems(360. / 16.))
                    .overflow_y_scroll()
                    .track_scroll(&scroll)
                    .px(rems(6. / 16.))
                    .pb(rems(6. / 16.));
                let mut index = 0;
                let matched = rows
                    .iter()
                    .any(|r| matches!(r, Row::Pick(Pick::Model(_)) | Row::Off(_)));
                for row in &rows {
                    let (pick, off) = match row {
                        Row::Provider(provider) => {
                            list = list.child(
                                h_flex()
                                    .gap_1p5()
                                    .px_2()
                                    .pt_2()
                                    .pb_1()
                                    .child(
                                        div()
                                            .size(rems(6. / 16.))
                                            .rounded_full()
                                            .bg(ui::provider_color(provider)),
                                    )
                                    .child(ui::section_label(language::provider_name(
                                        cx, provider,
                                    ))),
                            );
                            continue;
                        }
                        Row::NoReviews => {
                            let why: SharedString =
                                language::text(cx, "profiles.say.reviews_refused").into();
                            list = list.child(
                                div()
                                    .id("model-menu-no-reviews")
                                    .debug_selector(|| "model-menu-no-reviews".into())
                                    .role(Role::Note)
                                    .aria_label(why.clone())
                                    .px_2()
                                    .pb_1()
                                    .text_size(rems(12. / 16.))
                                    .text_color(ui::muted())
                                    .child(why),
                            );
                            continue;
                        }
                        Row::Pick(pick) => (*pick, false),
                        Row::Off(i) => (Pick::Model(*i), true),
                    };
                    let (title, detail, icon, chosen): (SharedString, Option<SharedString>, _, _) =
                        match pick {
                            Pick::Inherit => {
                                (inherit.clone().into(), None, None, current == Some(None))
                            }
                            Pick::Model(i) => {
                                let model = &models[i];
                                (
                                    model.name.clone().into(),
                                    Some(model.id.clone().into()),
                                    None,
                                    current.as_ref().and_then(Option::as_deref)
                                        == Some(model.route_id().as_str()),
                                )
                            }
                            Pick::Custom => (
                                if matched {
                                    language::text(cx, "profiles.menu.custom_id")
                                } else {
                                    language::text(cx, "profiles.menu.no_match_custom")
                                }
                                .into(),
                                None,
                                Some(IconName::Plus),
                                false,
                            ),
                        };
                    let name = title.clone();
                    let content = v_flex()
                        .flex_1()
                        .min_w_0()
                        .child(
                            div()
                                .truncate()
                                .text_size(rems(13. / 16.))
                                .text_color(match pick {
                                    _ if off => ui::faint(),
                                    _ if chosen => ui::accent(),
                                    Pick::Model(_) => ui::fg(),
                                    _ => ui::muted(),
                                })
                                .child(title),
                        )
                        .children(detail.map(|id| {
                            div()
                                .truncate()
                                .font_family(ui::mono())
                                .text_size(ui::code_rems(11.))
                                .text_color(ui::faint())
                                .child(id)
                        }));
                    if let Row::Off(i) = row {
                        // A `picker_row` that neither lights up nor presses.
                        list = list.child(
                            h_flex()
                                .id(("model-menu-off", *i))
                                .debug_selector(|| "model-menu-off".into())
                                .role(Role::ListBoxOption)
                                .aria_label(name)
                                .aria_selected(chosen)
                                .w_full()
                                .gap_2()
                                .px_3()
                                .py_1p5()
                                .child(content)
                                .when(chosen, |d| {
                                    d.child(
                                        Icon::new(IconName::Check).xsmall().text_color(ui::faint()),
                                    )
                                })
                                .test_support()
                                .a11y_disabled(true),
                        );
                        continue;
                    }
                    let highlighted = index == cursor;
                    index += 1;
                    let weak = weak.clone();
                    let key = key.clone();
                    list = list.child(
                        ui::picker_row(
                            ("model-menu-row", index),
                            highlighted,
                            chosen,
                            icon,
                            content,
                        )
                        .role(Role::ListBoxOption)
                        .aria_label(name)
                        .aria_selected(chosen)
                        .when(pick == Pick::Custom, |d| d.mt_1())
                        .on_click(move |_, window, cx| {
                            let _ = weak.update(cx, |this, cx| this.choose(&key, pick, window, cx));
                        })
                        .test_support(),
                    );
                }
                let content = v_flex()
                    .w_full()
                    .font_family(cx.theme().font_family.clone())
                    .text_color(ui::fg())
                    .child(ui::search_well(&search))
                    .child(div().relative().child(list).vertical_scrollbar(&scroll));
                ui::island(cx)
                    .w_full()
                    .child(ui::popover_in(
                        ElementId::Name("model-menu-in".into()),
                        content,
                    ))
                    .into_any_element()
            })
    }
}
