//! A row's model, effort and Fast cells and their menus; the model picker
//! itself is `model_menu`. A row stands for one agent, a job or every agent.

use crate::shared::button::ActionButton;
use gentle_core::profiles::{
    RouteEntry, Shared, THINKING_LEVELS, clamp_level, is_review_role, job_route, parse_model_ref,
    shared_model, shared_thinking, takes_effort,
};
use gpui_kit::assets::IconName;
use gpui_kit::component::popover::Popover;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::features::profiles::{ALL_ROW, ProfilesView, supported_levels};
use crate::shared::language;
use crate::shared::ui;

/// The effort and Fast cells' widths, px at 100 %.
const EFFORT_W: f32 = 108.;
const FAST_W: f32 = 76.;

impl ProfilesView {
    pub(in crate::features::profiles) fn inherit_label(&self, key: &str, cx: &App) -> String {
        match key {
            k if Self::is_orchestrator(k) => language::text(cx, "profiles.cell.leave_untouched"),
            k if is_review_role(k) => language::text(cx, "profiles.cell.pi_persisted_model"),
            _ => language::text(cx, "profiles.cell.inherit"),
        }
    }

    /// The model a row shows: every agent's when they share it, else what
    /// most of the row's agents have.
    pub(super) fn row_model(&self, key: &str) -> Shared {
        let keys = self.target_keys(key);
        if key == ALL_ROW {
            shared_model(&self.draft, &keys)
        } else {
            Shared::Same(job_route(&self.draft, &keys).entry.model)
        }
    }

    /// The effort a row shows, as [`Self::row_model`].
    fn row_thinking(&self, key: &str) -> Shared {
        let keys = self.target_keys(key);
        if key == ALL_ROW {
            shared_thinking(&self.draft, &keys)
        } else {
            Shared::Same(job_route(&self.draft, &keys).entry.thinking)
        }
    }

    /// Whether any agent of the row has an unsaved `field`.
    fn is_edited(&self, key: &str, field: fn(&RouteEntry) -> &Option<String>) -> bool {
        self.target_keys(key).iter().any(|key| {
            self.draft.get(key).and_then(|e| field(e).as_ref())
                != self.stored.get(key).and_then(|e| field(e).as_ref())
        })
    }

    /// The efforts to choose from: the ones some agent of the row can take.
    pub(in crate::features::profiles) fn row_levels(&self, key: &str) -> Vec<&'static str> {
        let supported: Vec<_> = self
            .target_keys(key)
            .iter()
            .filter(|key| takes_effort(&self.draft, key))
            .map(|key| {
                let model = self.draft.get(key).and_then(|e| e.model.as_deref());
                supported_levels(&self.models, model)
            })
            .collect();
        THINKING_LEVELS
            .iter()
            .copied()
            .filter(|level| {
                supported
                    .iter()
                    .any(|levels| levels.as_ref().is_none_or(|l| l.contains(level)))
            })
            .collect()
    }

    /// A cell's trigger, as every select in the app: the value, and a
    /// chevron; `warning` while it isn't saved.
    fn cell_trigger(&self, id: String, label: String, set: bool, edited: bool) -> ActionButton {
        ui::tab_stop(
            ActionButton::new(SharedString::from(id))
                .small()
                .w_full()
                .font_family(ui::mono())
                .text_size(ui::code_rems(12.))
                .text_color(if edited {
                    ui::warning()
                } else if set {
                    ui::fg()
                } else {
                    ui::muted()
                })
                .label(label)
                .dropdown_caret(true)
                .disabled(self.busy),
        )
    }

    pub(super) fn render_model_cell(&self, key: &str, cx: &mut Context<Self>) -> AnyElement {
        let current = self.row_model(key);
        let inherit = self.inherit_label(key, cx);
        let label = match &current {
            Shared::Same(Some(model)) => {
                parse_model_ref(model).map_or_else(|| model.clone(), |(_, id)| id)
            }
            Shared::Same(None) if is_review_role(key) => {
                language::text(cx, "profiles.cell.pi_default")
            }
            Shared::Same(None) => inherit.clone(),
            Shared::Mixed => language::text(cx, "profiles.cell.mixed"),
        };
        let edited = self.is_edited(key, |e| &e.model);
        let set = matches!(current, Shared::Same(Some(_)));
        let mut trigger = self.cell_trigger(format!("model-{key}"), label, set, edited);
        // The provider too: two may serve the same model.
        if let Shared::Same(Some(model)) = current {
            trigger = trigger.tooltip(model);
        }
        // A stretched column gives the trigger a definite width, so a long
        // model id ellipsizes instead of spilling into the effort column.
        v_flex()
            .flex_1()
            .min_w_0()
            .overflow_hidden()
            .child(self.render_model_menu(key, trigger, inherit, cx))
            .into_any_element()
    }

    pub(super) fn render_effort_cell(&self, key: &str, cx: &mut Context<Self>) -> AnyElement {
        let model = self.row_model(key);
        if Self::is_orchestrator(key) && model == Shared::Same(None) {
            return div()
                .w(rems(EFFORT_W / 16.))
                .flex_shrink_0()
                .px_2()
                .text_xs()
                .text_color(ui::faint())
                .child(language::text(cx, "profiles.cell.follows_model"))
                .into_any_element();
        }
        let current = self.row_thinking(key);
        let supported = match &model {
            Shared::Same(model) => supported_levels(&self.models, model.as_deref()),
            Shared::Mixed => None,
        };
        let label = match &current {
            Shared::Same(Some(level)) => match &supported {
                Some(levels) if !levels.contains(&level.as_str()) => {
                    format!("{level} → {}", clamp_level(level, levels))
                }
                _ => level.clone(),
            },
            Shared::Same(None) if is_review_role(key) => {
                language::text(cx, "profiles.cell.pi_default")
            }
            Shared::Same(None) => language::text(cx, "profiles.cell.inherit"),
            Shared::Mixed => language::text(cx, "profiles.cell.mixed"),
        };
        let edited = self.is_edited(key, |e| &e.thinking);
        let set = matches!(current, Shared::Same(Some(_)));
        let trigger = self.cell_trigger(format!("effort-{key}"), label, set, edited);
        let options = self.row_levels(key);
        let inherit = if is_review_role(key) {
            language::text(cx, "profiles.cell.pi_persisted_effort")
        } else {
            language::text(cx, "profiles.cell.inherit_effort")
        };
        let weak = cx.entity().downgrade();
        let toggle = weak.clone();
        let open = self.effort_menu.as_deref() == Some(key);
        let key = key.to_string();
        let toggle_key = key.clone();
        // `None` when the agents differ: then no option is the chosen one.
        let current = match current {
            Shared::Same(level) => Some(level),
            Shared::Mixed => None,
        };
        let menu = Popover::new(SharedString::from(format!("effort-menu-{key}")))
            .anchor(Anchor::TopLeft)
            .trigger(trigger)
            .open(open)
            .on_open_change(move |open, _, cx| {
                let key = open.then(|| toggle_key.clone());
                let _ = toggle.update(cx, |this, cx| {
                    this.effort_menu = key;
                    cx.notify();
                });
            })
            .w(rems(240. / 16.))
            .appearance(false)
            .content(move |_, window, cx| {
                // ↑/↓ from the row's effort (Inherit first), Enter picks, as a click.
                let start = current
                    .as_ref()
                    .and_then(Option::as_deref)
                    .and_then(|level| options.iter().position(|o| *o == level))
                    .map_or(0, |i| i + 1);
                let keys = ui::PopoverKeys::new("effort-menu-keys", start, window, cx);
                let cursor = keys.cursor(cx);
                let row = |i: usize, label: SharedString, level: Option<String>| {
                    let chosen = current.as_ref() == Some(&level);
                    let weak = weak.clone();
                    let key = key.clone();
                    h_flex()
                        .id(("effort-row", i))
                        .role(Role::ListBoxOption)
                        .aria_label(label.clone())
                        .aria_selected(chosen)
                        .w_full()
                        .gap_2()
                        .px_3()
                        .py_1p5()
                        .rounded(rems(ui::ISLAND_ROW / 16.))
                        .cursor_pointer()
                        .on_hover(keys.hover(i))
                        .when(i == cursor, |d| d.bg(ui::surface_hover()))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(rems(13. / 16.))
                                .when(level.is_some(), |d| {
                                    d.font_family(ui::mono()).text_size(ui::code_rems(13.))
                                })
                                .text_color(if chosen {
                                    ui::accent()
                                } else if level.is_some() {
                                    ui::fg()
                                } else {
                                    ui::muted()
                                })
                                .child(label),
                        )
                        .when(chosen, |d| {
                            d.child(
                                Icon::new(IconName::Check)
                                    .xsmall()
                                    .text_color(ui::accent_icon()),
                            )
                        })
                        .on_click(move |_, _, cx| {
                            let _ = weak.update(cx, |this, cx| {
                                this.effort_menu = None;
                                this.set_thinking(&key, level.clone(), cx);
                            });
                        })
                        .test_support()
                };
                let rows = std::iter::once(row(0, inherit.clone().into(), None)).chain(
                    options
                        .iter()
                        .enumerate()
                        .map(|(i, l)| row(i + 1, (*l).into(), Some(l.to_string()))),
                );
                let (pick, key, options) = (weak.clone(), key.clone(), options.clone());
                let list = keys.list(
                    v_flex()
                        .w_full()
                        .p(rems(6. / 16.))
                        .font_family(cx.theme().font_family.clone())
                        .children(rows),
                    options.len() + 1,
                    move |i, _, _, cx| {
                        let level = i.checked_sub(1).map(|i| options[i].to_string());
                        let _ = pick.update(cx, |this, cx| {
                            this.effort_menu = None;
                            this.set_thinking(&key, level, cx);
                        });
                    },
                );
                ui::island(cx)
                    .w_full()
                    .child(ui::popover_in(
                        ElementId::Name("effort-menu-in".into()),
                        list,
                    ))
                    .into_any_element()
            });
        v_flex()
            .w(rems(EFFORT_W / 16.))
            .flex_shrink_0()
            .overflow_hidden()
            .child(menu)
            .into_any_element()
    }

    /// The Fast switch, on the rows whose model offers it.
    pub(super) fn render_fast_cell(&self, key: &str, cx: &mut Context<Self>) -> AnyElement {
        let cell = div().w(rems(FAST_W / 16.)).flex_none();
        let Some(on) = self.row_fast(key) else {
            return cell.into_any_element();
        };
        let edited = self.is_edited(key, |e| &e.tier);
        let row = Self::row_label(key, cx);
        let key = key.to_string();
        cell.text_color(if edited {
            ui::warning()
        } else if on {
            ui::fg()
        } else {
            ui::muted()
        })
        .child(
            Switch::new(SharedString::from(format!("fast-{key}")))
                .small()
                .checked(on)
                .color(ui::accent())
                .label(language::text(cx, "profiles.cell.fast"))
                .accessibility_label(
                    language::text(cx, "profiles.cell.fast_for").replace("{row}", &row),
                )
                .tooltip(language::text(cx, "profiles.cell.fast_tip"))
                .disabled(self.busy)
                .on_click(cx.listener(move |this, on: &bool, _, cx| this.set_fast(&key, *on, cx))),
        )
        .into_any_element()
    }
}
