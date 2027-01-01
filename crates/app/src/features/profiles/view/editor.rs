//! The shown profile: where it applies, who writes code, and its models by
//! job, with a row on top that sets every agent.

use crate::shared::button::ActionButton;
use gentle_core::profiles::{
    Job, ORCHESTRATOR, OrchestratorMode, PinRead, changed_jobs, format_selection, is_review_role,
    job_route, pin_notes, unmatched_notes,
};
use gpui_kit::assets::IconName;
use gpui_kit::component::input::Input;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{Disableable as _, Icon, Selectable as _, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::features::profiles::library::job_texts;
use crate::features::profiles::{ALL_ROW, ProfilesView, job_row};
use crate::shared::language;
use crate::shared::ui;
use crate::shared::ui::ScrollArea as _;

/// A row's name and its cells (model, effort, Fast, open), in px at 100 %:
/// the cells wrap under the name together when both don't fit.
const NAME_W: f32 = 170.;
const CELLS_W: f32 = 380.;
/// The last cell: the button that opens a job.
const OPEN_W: f32 = 28.;

impl ProfilesView {
    /// The shown profile is this session's, with nothing left to save.
    pub(in crate::features::profiles) fn applied_in_session(&self) -> bool {
        self.selected.is_some() && self.in_session == self.selected && self.change_count() == 0
    }

    /// The shown profile is the default, with nothing left to save.
    pub(super) fn applied_as_default(&self) -> bool {
        self.selected.is_some() && self.file.active == self.selected && self.change_count() == 0
    }

    /// What using the shown profile would change in this session, when it is
    /// on another one.
    fn session_changes(&self, cx: &App) -> Option<String> {
        let session = self.in_session.as_deref()?;
        if Some(session) == self.selected.as_deref() {
            return None;
        }
        let now = self.file.get(session)?;
        let mut parts: Vec<String> = changed_jobs(now, &self.draft, &self.jobs())
            .into_iter()
            .map(|job| language::text(cx, job_texts(job).0))
            .collect();
        if self.file.orchestrator_mode(session) != self.draft_mode {
            parts.push(language::text(cx, "profiles.mode.label"));
        }
        if self.file.controlled_engineering(session) != self.draft_controlled {
            parts.push(language::text(cx, "profiles.controlled.label"));
        }
        Some(if parts.is_empty() {
            language::text(cx, "profiles.scope.same_as_session")
        } else {
            language::text(cx, "profiles.scope.would_change").replace("{parts}", &parts.join(", "))
        })
    }

    fn render_top(&self, alone: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let name = self.selected.clone().unwrap_or_default();
        let marks = self.marks(&name);
        let mut tags = Self::tags(&marks, cx);
        tags.extend(Self::account(&marks, cx));
        let unused = !(marks.in_session || marks.active || marks.pinned);
        let unsaved = self.change_count() > 0;
        // None at the Command center: there is nothing to apply it to.
        let in_front = self.session.is_some();
        let session = if self.applied_in_session() {
            ActionButton::new("use-session")
                .small()
                .icon(Icon::new(IconName::Check))
                .label(language::text(cx, "profiles.scope.used_in_session"))
                .disabled(true)
        } else {
            ui::tab_stop(
                ActionButton::new("use-session")
                    .small()
                    // Save is the main action while there is something to
                    // save.
                    .when(!unsaved, |b| b.primary())
                    .icon(Icon::new(IconName::CircleCheck))
                    .label(language::text(cx, "profiles.footer.use_session"))
                    .tooltip(if in_front {
                        language::text(cx, "profiles.footer.use_session_tip")
                    } else {
                        language::text(cx, "profiles.footer.use_session_needs_tab")
                    })
                    .debug_selector(|| "use-session".into())
                    .disabled(self.busy || !in_front)
                    .on_click(cx.listener(|this, _, _, cx| this.use_in_session(cx))),
            )
        };
        v_flex()
            .flex_none()
            .px_4()
            .pt_3()
            .pb_3()
            .gap_2()
            .when(alone, |d| {
                d.child(
                    h_flex().child(ui::tab_stop(
                        ActionButton::new("profiles-back")
                            .ghost()
                            .xsmall()
                            .icon(Icon::new(IconName::ArrowLeft))
                            .label(language::text(cx, "profiles.list.all"))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.library.editing = false;
                                this.library.revealed = false;
                                cx.notify();
                            })),
                    )),
                )
            })
            .child(
                h_flex()
                    .flex_wrap()
                    .items_start()
                    .gap_x_3()
                    .gap_y_2()
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w(rems(200. / 16.))
                            .gap_1()
                            .child(
                                h_flex()
                                    .flex_wrap()
                                    .gap_2()
                                    .child(
                                        div()
                                            .min_w_0()
                                            .truncate()
                                            .text_base()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(ui::fg())
                                            .child(name),
                                    )
                                    .children(
                                        tags.into_iter().map(|(tag, color)| ui::chip(tag, color)),
                                    )
                                    .when(unused, |d| {
                                        d.child(
                                            div().text_xs().text_color(ui::muted()).child(
                                                language::text(cx, "profiles.scope.no_parts"),
                                            ),
                                        )
                                    }),
                            )
                            .children(
                                self.session_changes(cx).map(|text| {
                                    div().text_xs().text_color(ui::muted()).child(text)
                                }),
                            ),
                    )
                    .child(
                        h_flex()
                            .flex_none()
                            .gap_2()
                            .when(!self.applied_as_default(), |d| {
                                d.child(ui::tab_stop(
                                    ActionButton::new("make-default")
                                        .small()
                                        .icon(Icon::new(IconName::Star))
                                        .label(language::text(cx, "profiles.footer.make_default"))
                                        .tooltip(language::text(
                                            cx,
                                            "profiles.footer.make_default_tip",
                                        ))
                                        .disabled(self.busy)
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.request_make_default(cx)
                                        })),
                                ))
                            })
                            .child(session)
                            .child(self.render_more_menu(cx)),
                    ),
            )
    }

    fn set_mode(&mut self, mode: OrchestratorMode, cx: &mut Context<Self>) {
        if !self.busy {
            self.draft_mode = mode;
            cx.notify();
        }
    }

    /// Who writes code (gentle-pi's per-profile `workflow`) and Controlled
    /// Engineering, edited in the draft like a model.
    fn render_workflow(&self, cx: &mut Context<Self>) -> impl IntoElement {
        const MODES: [OrchestratorMode; 2] =
            [OrchestratorMode::Organic, OrchestratorMode::FullDelegation];
        let label = |key: &'static str, edited: bool| {
            div()
                .text_xs()
                .text_color(if edited { ui::warning() } else { ui::muted() })
                .child(language::text(cx, key))
        };
        let mode_tip = format!(
            "{}: {}\n{}: {}",
            language::text(cx, "profiles.mode.organic"),
            language::text(cx, "profiles.mode.organic_tip"),
            language::text(cx, "profiles.mode.full_delegation"),
            language::text(cx, "profiles.mode.full_delegation_tip"),
        );
        let modes = ui::tab_stop(ui::segmented(
            "profile-mode",
            language::text(cx, "profiles.mode.label"),
            &[
                language::text(cx, "profiles.mode.organic"),
                language::text(cx, "profiles.mode.full_delegation"),
            ],
            MODES.iter().position(|mode| *mode == self.draft_mode),
            cx.listener(|this, ix: &usize, _, cx| this.set_mode(MODES[*ix], cx)),
        ))
        .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
            let mode = match event.keystroke.key.as_str() {
                "left" => MODES[0],
                "right" => MODES[1],
                _ => return,
            };
            this.set_mode(mode, cx);
            cx.stop_propagation();
        }))
        .tooltip(move |window, cx| ui::tooltip(mode_tip.clone()).build(window, cx));
        h_flex()
            .flex_wrap()
            .gap_x_6()
            .gap_y_2()
            .child(
                h_flex()
                    .gap_2()
                    .child(label(
                        "profiles.mode.label",
                        self.draft_mode != self.stored_mode,
                    ))
                    .child(modes),
            )
            .child(
                h_flex()
                    .gap_2()
                    .child(label(
                        "profiles.controlled.label",
                        self.draft_controlled != self.stored_controlled,
                    ))
                    .child(
                        Switch::new("profile-controlled")
                            .small()
                            .checked(self.draft_controlled)
                            .color(ui::accent())
                            .accessibility_label(language::text(cx, "profiles.controlled.label"))
                            .tooltip(language::text(cx, "profiles.controlled.on_tip"))
                            .disabled(self.busy)
                            .on_click(cx.listener(|this, on: &bool, _, cx| {
                                this.draft_controlled = *on;
                                cx.notify();
                            })),
                    ),
            )
    }

    /// One row of the editor: `name` on the left; the model, the effort and
    /// Fast of `key` on the right, and `open` last.
    fn render_row(
        &self,
        key: &str,
        name: impl IntoElement,
        open: Option<AnyElement>,
        cx: &mut Context<Self>,
    ) -> Div {
        let custom = self.custom_target.as_deref() == Some(key);
        v_flex()
            .child(
                h_flex()
                    .flex_wrap()
                    .gap_x_3()
                    .gap_y_1p5()
                    .child(
                        div()
                            .flex_grow(1.)
                            .flex_basis(rems(NAME_W / 16.))
                            .min_w_0()
                            .child(name),
                    )
                    .child(
                        h_flex()
                            .flex_grow(2.)
                            .flex_basis(rems(CELLS_W / 16.))
                            .min_w_0()
                            .gap_2()
                            .child(self.render_model_cell(key, cx))
                            .child(self.render_effort_cell(key, cx))
                            .child(self.render_fast_cell(key, cx))
                            .child(div().w(rems(OPEN_W / 16.)).flex_none().children(open)),
                    ),
            )
            .when(custom, |d| {
                d.child(
                    h_flex()
                        .pt_2()
                        .gap_2()
                        .child(
                            ui::field()
                                .flex_1()
                                .min_w_0()
                                .child(Input::new(&self.custom_input).appearance(false).small()),
                        )
                        .child(ui::tab_stop(
                            ActionButton::new("custom-cancel")
                                .small()
                                .ghost()
                                .label(language::text(cx, "profiles.cancel"))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.custom_target = None;
                                    cx.notify();
                                })),
                        ))
                        .child(ui::tab_stop(
                            ActionButton::new("custom-apply")
                                .small()
                                .icon(Icon::new(IconName::Check))
                                .label(language::text(cx, "profiles.row.set"))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.submit_custom(window, cx)
                                })),
                        )),
                )
            })
    }

    /// A row's title and the line under it.
    fn row_name(title: String, hint: String) -> Div {
        v_flex()
            .gap_0p5()
            .child(
                div()
                    .text_sm()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(ui::fg())
                    .child(title),
            )
            .child(div().text_xs().text_color(ui::muted()).child(hint))
    }

    /// A card for one row and what opens under it, named for a screen reader
    /// since its controls only say their values.
    fn row_card(key: &str, title: &str) -> Stateful<Div> {
        ui::card()
            .id(SharedString::from(format!("row-{key}")))
            .role(Role::Group)
            .aria_label(SharedString::from(title.to_string()))
            .px_3()
            .py_2()
    }

    fn render_all(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let title = language::text(cx, "profiles.row.all");
        let name = Self::row_name(title.clone(), language::text(cx, "profiles.row.all_hint"));
        Self::row_card(ALL_ROW, &title)
            .bg(ui::raised())
            .child(self.render_row(ALL_ROW, name, None, cx))
    }

    /// Something about the profile to know, in view while it is so.
    fn note(id: impl Into<ElementId>, text: impl Into<SharedString>) -> Stateful<Div> {
        let text = text.into();
        h_flex()
            .id(id)
            .role(Role::Note)
            .aria_label(text.clone())
            .gap_2()
            .px_3()
            .py_2()
            .items_start()
            .rounded_lg()
            .bg(ui::warning().opacity(0.08))
            .text_xs()
            .text_color(ui::muted())
            .child(
                Icon::new(IconName::TriangleAlert)
                    .xsmall()
                    .flex_shrink_0()
                    .text_color(ui::warning()),
            )
            .child(div().flex_1().min_w_0().child(text))
    }

    /// Why a review among `agents` doesn't work, under their row.
    fn broken_review(&self, agents: &[String], cx: &App) -> Option<Div> {
        self.has_broken_review(agents).then(|| {
            let why = language::text(cx, "profiles.say.reviews_refused");
            div().pt_2().child(Self::note("broken-review", why))
        })
    }

    fn render_job(&self, job: Job, agents: &[String], cx: &mut Context<Self>) -> AnyElement {
        let (title, hint) = job_texts(job);
        let title = language::text(cx, title);
        let differ = job_route(&self.draft, agents).differ;
        let hint = match differ {
            0 => language::text(cx, hint),
            1 => language::text(cx, "profiles.job.differ_one"),
            _ => language::text(cx, "profiles.job.differ").replace("{n}", &differ.to_string()),
        };
        // A lone agent under Other opens too, to say which one it is.
        let opens = agents.len() > 1 || job == Job::Other;
        let open = opens && self.library.open_jobs.contains(&job);
        let toggle = opens.then(|| {
            ui::tab_stop(
                ActionButton::new(SharedString::from(format!("open-{job:?}")))
                    .small()
                    .ghost()
                    .icon(Icon::new(if open {
                        IconName::ChevronDown
                    } else {
                        IconName::ChevronRight
                    }))
                    .tooltip(
                        language::text(cx, "profiles.job.agents")
                            .replace("{job}", &title)
                            .replace("{n}", &agents.len().to_string()),
                    )
                    .open(open)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let jobs = &mut this.library.open_jobs;
                        match jobs.iter().position(|other| *other == job) {
                            Some(at) => {
                                jobs.remove(at);
                            }
                            None => jobs.push(job),
                        }
                        cx.notify();
                    })),
            )
            .into_any_element()
        });
        let key = job_row(job);
        let row = self.render_row(&key, Self::row_name(title.clone(), hint), toggle, cx);
        let no_rdd = (job == Job::Orchestrator && self.skips_rdd()).then(|| {
            let note = Self::note("no-rdd", language::text(cx, "profiles.job.no_rdd"));
            div()
                .pt_2()
                .child(note.debug_selector(|| "orchestrator-no-rdd".into()))
        });
        Self::row_card(&key, &title)
            .child(row)
            .children(no_rdd)
            // Open, the agent that has it says so.
            .when(!open, |d| d.children(self.broken_review(agents, cx)))
            .when(open, |d| {
                d.children(agents.iter().map(|agent| {
                    let hint = is_review_role(agent)
                        .then(|| language::text(cx, "profiles.row.review_role"));
                    let name = v_flex()
                        .pl_3()
                        .child(
                            div()
                                .truncate()
                                .font_family(ui::mono())
                                .text_size(ui::code_rems(12.))
                                .text_color(ui::muted())
                                .child(agent.clone()),
                        )
                        .children(
                            hint.map(|hint| div().text_xs().text_color(ui::faint()).child(hint)),
                        );
                    div()
                        .id(SharedString::from(format!("row-{agent}")))
                        .role(Role::Group)
                        .aria_label(SharedString::from(agent.clone()))
                        .pt_2()
                        .child(self.render_row(agent, name, None, cx))
                        .children(self.broken_review(std::slice::from_ref(agent), cx))
                }))
            })
            .into_any_element()
    }

    /// Where profiles apply now, whichever is shown.
    fn render_facts(&self, cx: &App) -> impl IntoElement {
        let default = match &self.file.active {
            Some(active) => format!(
                "{} {active}",
                language::text(cx, "profiles.scope.global_default_prefix")
            ),
            None => language::text(cx, "profiles.scope.no_global_default"),
        };
        let pin = match &self.pin {
            None => language::text(cx, "profiles.scope.no_pin"),
            Some(status) => {
                let layer = |read: &PinRead| match read {
                    PinRead::Missing => language::text(cx, "profiles.scope.layer_none"),
                    PinRead::Invalid => language::text(cx, "profiles.scope.layer_invalid"),
                    PinRead::Valid(p) => p.clone(),
                };
                format!(
                    "{}{}{}{}",
                    language::text(cx, "profiles.scope.pin_prefix"),
                    layer(&status.local),
                    language::text(cx, "profiles.scope.pin_mid"),
                    layer(&status.repo)
                )
            }
        };
        let pi_default = format!(
            "{} {}",
            language::text(cx, "profiles.table.pi_default_prefix"),
            self.pi_default.as_ref().map_or_else(
                || language::text(cx, "profiles.table.not_set"),
                |entry| format_selection(Some(entry))
            ),
        );
        h_flex()
            .flex_wrap()
            .px_1()
            .gap_x_3()
            .gap_y_0p5()
            .text_xs()
            .text_color(ui::faint())
            .child(default)
            .child(pin)
            .child(pi_default)
    }

    /// The editor; `alone` when it has the screen to itself and leads back
    /// to the list.
    pub(super) fn render_editor(&self, alone: bool, cx: &mut Context<Self>) -> AnyElement {
        let pane = v_flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .min_h_0()
            .debug_selector(|| "profiles-editor-pane".into());
        if self.selected.is_none() {
            return pane
                .items_center()
                .py_8()
                .gap_2()
                .child(Icon::new(IconName::Route).text_color(ui::faint()))
                .child(
                    div()
                        .text_sm()
                        .text_color(ui::muted())
                        .child(language::text(cx, "profiles.empty.none")),
                )
                .into_any_element();
        }
        let notes = self
            .notices
            .iter()
            .cloned()
            .chain(pin_notes(self.pin.as_ref(), &self.file))
            .chain(unmatched_notes(&self.draft, &self.names));
        let jobs: Vec<AnyElement> = self
            .jobs()
            .into_iter()
            .map(|(job, agents)| self.render_job(job, &agents, cx))
            .collect();
        pane.child(self.render_top(alone, cx))
            .child(
                v_flex()
                    .id("profiles-editor")
                    .flex_1()
                    .min_h_0()
                    .scroll_y()
                    .px_4()
                    .pb_4()
                    .gap_2()
                    .child(self.render_workflow(cx))
                    .children(
                        notes
                            .enumerate()
                            .map(|(i, text)| Self::note(("profile-note", i), text)),
                    )
                    .child(
                        h_flex()
                            .flex_wrap()
                            .px_1()
                            .pt_1()
                            .gap_x_3()
                            .child(ui::section_label(language::text(
                                cx,
                                "profiles.table.models_by_job",
                            )))
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(ui::muted())
                                    .child(language::text(cx, "profiles.table.models_hint")),
                            ),
                    )
                    .child(self.render_all(cx))
                    .children(jobs)
                    .child(
                        h_flex()
                            .px_1()
                            .gap_2()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_xs()
                                    .text_color(ui::muted())
                                    .whitespace_normal()
                                    .child(language::text(cx, "profiles.table.providers")),
                            )
                            .child(crate::features::settings::privacy_link(
                                "profiles-privacy",
                                cx,
                            )),
                    )
                    .child(self.render_facts(cx)),
            )
            .into_any_element()
    }

    /// Whether `key` is the orchestrator's row, by its name or its job.
    pub(super) fn is_orchestrator(key: &str) -> bool {
        key == ORCHESTRATOR || key == job_row(Job::Orchestrator)
    }
}
