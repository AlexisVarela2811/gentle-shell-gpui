//! Title bar chrome, tabs, pane tree and pane rendering.

use super::all_sessions::{saved_failed, saved_needs_you};
use super::badge::{Mark, workspace_avatar};
use super::menu::WorkspaceMenuSource;
use super::tab_panel::TabMenu;
use super::*;
use crate::shared::button::ActionButton;
use crate::shared::language;
use gentle_core::tab_attention::{TabStatus, tab_status};
use gpui_kit::component::Selectable as _;

impl Workspace {
    // ── Rendering ───────────────────────────────────────────────────────────

    // The chrome reads each pane's `title`/`running` snapshot, never the
    // views themselves: see `Pane::title`.
    /// The task list a tab's ring shows: its first agent's that has one.
    pub(super) fn tab_todo(&self, tab: &Tab) -> Option<crate::features::session::TodoBrief> {
        tab.leaves()
            .iter()
            .find_map(|id| self.panes.get(id).and_then(|p| p.todo.clone()))
    }

    pub(super) fn tab_running(&self, tab: &Tab) -> bool {
        tab.leaves()
            .iter()
            .any(|id| self.panes.get(id).is_some_and(|p| p.running))
    }

    /// A pane's session is listed asleep on its own machine, local or remote.
    pub(super) fn pane_asleep(&self, id: PaneId, cx: &App) -> bool {
        self.panes
            .get(&id)
            .and_then(|pane| pane.session.as_ref())
            .is_some_and(|session| session.read(cx).listed_asleep(cx))
    }

    /// A pane's session failed: its agent, or its last turn.
    pub(super) fn pane_failed(&self, id: PaneId, cx: &App) -> bool {
        self.panes
            .get(&id)
            .and_then(|pane| pane.session.as_ref())
            .is_some_and(|session| session.read(cx).failed(cx))
    }

    /// A session of `tab` failed; of one not built yet, as its server lists
    /// it.
    pub(super) fn tab_failed(&self, tab: &Tab, cx: &App) -> bool {
        match &tab.state {
            TabState::Built { tree, .. } => {
                let mut panes = tree.leaves().into_iter();
                panes.any(|id| self.pane_failed(id, cx))
            }
            TabState::Unbuilt(saved) => {
                let panes = saved.layout.leaves();
                panes.iter().any(|pane| saved_failed(pane, cx))
            }
        }
    }

    /// The sleep mark shared by horizontal tabs and the workspace navigator.
    pub(super) fn tab_asleep(&self, tab: &Tab, cx: &App) -> bool {
        match &tab.state {
            TabState::Built { tree, .. } => {
                tree.leaves().into_iter().any(|id| self.pane_asleep(id, cx))
            }
            TabState::Unbuilt(_) => tab
                .state
                .saved_focused()
                .and_then(|pane| pane.served.as_deref())
                .is_some_and(|id| {
                    crate::features::remote::asleep(
                        gentle_core::remote_machines::THIS_MACHINE,
                        id,
                        cx,
                    )
                }),
        }
    }

    /// Pane `id`'s own state.
    pub(super) fn pane_status(&self, id: PaneId) -> Option<TabStatus> {
        let pane = self.panes.get(&id)?;
        tab_status(pane.needs_you, pane.running, pane.done_unseen)
    }

    /// What the panes of `tab` do. Those of a tab not built yet only say
    /// that their session, as its server lists it, waits for the user.
    fn tab_statuses(&self, tab: &Tab, cx: &App) -> Vec<TabStatus> {
        match &tab.state {
            TabState::Built { tree, .. } => tree
                .leaves()
                .into_iter()
                .filter_map(|id| self.pane_status(id))
                .collect(),
            TabState::Unbuilt(saved) => saved
                .layout
                .leaves()
                .iter()
                .filter(|pane| saved_needs_you(pane, cx))
                .map(|_| TabStatus::NeedsYou)
                .collect(),
        }
    }

    /// The status the horizontal strip draws for `tab`: the strongest of its
    /// panes'.
    pub(super) fn strip_status(&self, tab: &Tab, cx: &App) -> Option<TabStatus> {
        let panes = self.tab_statuses(tab, cx);
        let any = |status| panes.contains(&status);
        tab_status(
            any(TabStatus::NeedsYou),
            any(TabStatus::Running),
            any(TabStatus::DoneUnseen),
        )
    }

    /// What the agents of `space` do.
    pub(super) fn space_activity(&self, space: &Space, cx: &App) -> Activity {
        let mut activity = Activity::default();
        for status in space.tabs.iter().flat_map(|tab| self.tab_statuses(tab, cx)) {
            match status {
                TabStatus::NeedsYou => activity.needs_you += 1,
                TabStatus::Running => activity.working += 1,
                TabStatus::DoneUnseen => activity.done += 1,
            }
        }
        activity
    }

    /// The pane on screen right now: the focused pane of the shown tab, or the
    /// one read in the Command center, while the window is active and no screen
    /// covers it. Seeing it clears its "done, unseen" mark (issue #586).
    pub(super) fn seen_pane(&self, window: &Window, cx: &App) -> Option<PaneId> {
        if !window.is_window_active() || self.overlay.is_some() {
            return None;
        }
        if self.home.is_some() {
            let (view, _) = self.command_center.as_ref()?;
            return match view.read(cx).reading(window, cx)? {
                SessionKey::Pane(pane) => Some(pane),
                _ => None,
            };
        }
        self.focused_pane()
    }

    /// What the agents of the other workspaces do, for the workspace chip.
    fn elsewhere_activity(&self, cx: &App) -> Activity {
        let mut total = Activity::default();
        for (index, space) in self.spaces.iter().enumerate() {
            if index != self.current {
                let activity = self.space_activity(space, cx);
                total.working += activity.working;
                total.needs_you += activity.needs_you;
                total.done += activity.done;
            }
        }
        total
    }

    pub(super) fn pane_title(&self, id: PaneId) -> SharedString {
        self.panes
            .get(&id)
            .map(|p| p.title.clone())
            .unwrap_or_default()
    }

    /// The workspace and machine selector stays available with no workspace open.
    pub(super) fn render_workspace_chip(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let space = self.space();
        let name = space.map_or_else(
            || language::text(cx, "workspace.chip.empty"),
            |space| space.name.clone(),
        );
        // Agents in the other workspaces: a dot here, details in the switcher.
        let elsewhere = self.elsewhere_activity(cx);
        let (tip, dot) = if elsewhere.needs_you > 0 {
            (
                language::text(cx, "workspace.chip.needs_you"),
                Some(ui::warning()),
            )
        } else if elsewhere.working > 0 {
            (
                language::text(cx, "workspace.chip.working"),
                Some(ui::accent()),
            )
        } else if elsewhere.done > 0 {
            (
                language::text(cx, "workspace.chip.done"),
                Some(ui::success()),
            )
        } else {
            (language::text(cx, "workspace.chip.switch"), None)
        };
        // Named as its tooltip reads, without the keys.
        let (label, tip): (SharedString, SharedString) = if space.is_some() {
            let keyed = ui::with_action_keys(&tip, &OpenWorkspaces, None, cx);
            (tip.into(), keyed)
        } else {
            (name.clone().into(), name.clone().into())
        };
        h_flex()
            .id("workspace-chip")
            .role(Role::Button)
            .aria_label(label)
            .debug_selector(|| "workspace-chip".into())
            .h(rems(TITLE_ITEM / 16.))
            .pl(rems(5. / 16.))
            .pr(rems(6. / 16.))
            .gap(rems(7. / 16.))
            .flex_none()
            // Same shape and hover as a tab, with a lighter backing than the
            // active tab's: it labels the workspace (as in Tern) without
            // competing with it, and stays readable over a see-through
            // window or a busy backdrop.
            .rounded(rems(8. / 16.))
            .border_1()
            .border_color(ui::border().opacity(0.6))
            .bg(ui::popover_bg().opacity(0.55))
            .text_size(rems(12.5 / 16.))
            .cursor_pointer()
            .hover(|s| s.bg(ui::popover_bg().opacity(0.8)))
            .when(!self.popups_open(), |chip| {
                chip.tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            })
            // Keep clicks on the chip from turning into window drags: `occlude`
            // hides the title bar's drag area from Windows' hit test, and
            // stopping the mouse-down keeps TitleBar from starting a move.
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(|this, event: &ClickEvent, window, cx| {
                this.open_workspace_selector(event.position(), window, cx)
            }))
            .when_some(space, |chip, space| {
                chip.on_mouse_down(
                    MouseButton::Right,
                    cx.listener(|this, event: &MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        this.open_workspace_menu(
                            this.current,
                            WorkspaceMenuSource::Chip,
                            event.position,
                            window,
                            cx,
                        );
                    }),
                )
                .child(workspace_avatar(&Mark::of(space)))
            })
            .when(space.is_none(), |chip| {
                chip.child(Icon::new(IconName::Folder).xsmall().text_color(ui::muted()))
            })
            .map(|chip| {
                if space.is_some()
                    && self.renaming_workspace(self.current, WorkspaceMenuSource::Chip)
                {
                    chip.child(
                        div()
                            .w(rems(160. / 16.))
                            .child(self.workspace_rename_input(cx)),
                    )
                } else {
                    chip.child(
                        div()
                            .max_w(rems(160. / 16.))
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(ui::fg())
                            .child(name),
                    )
                }
            })
            .when_some(dot, |d, color| {
                d.child(
                    div()
                        .size(rems(6. / 16.))
                        .flex_none()
                        .rounded_full()
                        .bg(color),
                )
            })
            .child(
                Icon::new(IconName::ChevronDown)
                    .xsmall()
                    .text_color(ui::faint()),
            )
            .test_support()
    }

    pub(super) fn render_tabs(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let (tabs, shown) = self
            .space()
            .map_or((&[][..], 0), |space| (&space.tabs[..], space.active));
        // The Command center is the selection while it shows.
        let shown = self.home.is_none().then_some(shown);
        let weak = cx.entity().downgrade();
        // Drawn in the chosen order; `i` stays the tab's own position, which
        // clicks, drops and closing act on.
        let order = self.tab_display_order(self.current, cx);
        let close_label: SharedString = language::text(cx, "workspace.tabs.close").into();
        let strip = h_flex()
            .id("horizontal-tab-scroll")
            .role(Role::TabList)
            .aria_label(language::text(cx, "workspace.tabs.list"))
            .track_scroll(&self.tab_list.strip)
            .gap(px(2.))
            .min_w_0()
            .overflow_x_scroll()
            .children(
                order
                    .into_iter()
                    .filter_map(|i| tabs.get(i).map(|tab| (i, tab)))
                    .map(|(i, tab)| {
                        let active = Some(i) == shown;
                        let status = self.strip_status(tab, cx);
                        let failed = self.tab_failed(tab, cx);
                        let asleep = self.tab_asleep(tab, cx);
                        let focused = tab.focused();
                        let saved = tab.state.saved_focused();
                        let kind = match (&focused, &saved) {
                            (Some(id), _) => self.panes.get(id).map(|p| p.item.kind),
                            (None, Some(saved)) => Some(saved.kind),
                            _ => None,
                        }
                        .unwrap_or(PaneKind::Agent);
                        let count = tab.state.len();
                        let title = match (&focused, &saved) {
                            (Some(id), _) => self.pane_title(*id),
                            (None, Some(saved)) => sidebars::saved_title(saved, cx),
                            _ => SharedString::default(),
                        };
                        let icon_color = if active {
                            ui::accent_icon()
                        } else {
                            ui::faint()
                        };
                        let is_tab_selected = self.is_tab_selected(self.current, tab.id);
                        let drag = TabDrag {
                            tab: tab.id,
                            title: title.clone(),
                        };
                        let tab_menu = TabMenu {
                            space: self.current,
                            id: tab.id,
                            can_rename: kind == PaneKind::Agent && tab.is_built(),
                            pinned: tab.pinned,
                            can_up: false,
                            can_down: false,
                            compact: true,
                            on_server: self.tab_runs_on_server(tab, cx),
                        };
                        let item = h_flex()
                            .min_w_0()
                            .overflow_hidden()
                            .id(("tab", tab.id))
                            .role(Role::Tab)
                            .aria_label(title.clone())
                            .aria_selected(active)
                            .group("tab")
                            .child(self.track_tab_row(tab.id, sidebars::TabListKind::Strip))
                            .when(active, |d| d.child(self.reveal_strip_tab()))
                            .h(rems(TITLE_ITEM / 16.))
                            .pl(rems(10. / 16.))
                            .pr(rems(4. / 16.))
                            .gap(rems(7. / 16.))
                            .rounded(rems(8. / 16.))
                            .text_size(rems(12.5 / 16.))
                            .cursor_pointer()
                            .relative()
                            // The fill marks the active tab, like Tern; the petal icon
                            // carries the accent. The fill is the opaque popover layer
                            // with a hairline, so it reads over a see-through window
                            // and a busy backdrop alike; every tab keeps the border's
                            // width so none shifts when another is picked. A selected
                            // tab, the active one included, is ringed in petal.
                            .border_1()
                            .when(active, |this| {
                                this.bg(ui::popover_bg().opacity(0.92))
                                    .border_color(ui::border())
                                    .shadow_sm()
                                    .text_color(ui::fg())
                            })
                            .when(!active && is_tab_selected, |this| {
                                this.bg(ui::raised()).text_color(ui::fg())
                            })
                            .when(!active && !is_tab_selected, |this| {
                                this.border_color(gpui_kit::transparent_black())
                                    .text_color(ui::muted())
                                    .hover(|s| {
                                        s.bg(ui::surface_hover().opacity(0.6)).text_color(ui::fg())
                                    })
                            })
                            .when(is_tab_selected, |this| {
                                this.border_color(ui::petal().opacity(0.45))
                            })
                            // Keep clicks on tabs from turning into window drags (see the
                            // workspace chip).
                            .occlude()
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_mouse_down(
                                MouseButton::Right,
                                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                                    cx.stop_propagation();
                                    this.open_tab_menu(tab_menu, event.position, window, cx);
                                }),
                            )
                            // A double-click on an agent tab renames its session.
                            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                                let visible = this.drawn_tab_ids(cx);
                                this.on_tab_click(i, event, Some(visible), window, cx);
                            }))
                            // Drag a tab onto another to put it there.
                            .on_drag(drag, |drag, _, _, cx| {
                                cx.new(|_| DragChip(drag.title.clone()))
                            })
                            .drag_over::<TabDrag>(|style, _, _, _| {
                                style.bg(ui::petal().opacity(0.18))
                            })
                            .on_drop(cx.listener(move |this, drag: &TabDrag, _, cx| {
                                this.move_tab(drag.tab, i, cx)
                            }))
                            .drag_over::<PaneDrag>(|style, _, _, _| {
                                style.bg(ui::petal().opacity(0.18))
                            })
                            .on_drop(cx.listener(move |this, drag: &PaneDrag, window, cx| {
                                this.drop_pane_on_tab_list(drag.pane, i, window, cx)
                            }))
                            .child(
                                div()
                                    .size(rems(14. / 16.))
                                    .flex_none()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(match status {
                                        // The same slot as the spinner: amber while
                                        // an agent needs you, success when a run
                                        // ended unseen (issue #586).
                                        Some(TabStatus::NeedsYou) => div()
                                            .size(rems(7. / 16.))
                                            .rounded_full()
                                            .bg(ui::warning())
                                            .into_any_element(),
                                        Some(TabStatus::Running) => ui::pulse(
                                            div()
                                                .size(rems(7. / 16.))
                                                .rounded_full()
                                                .bg(ui::accent()),
                                        )
                                        .into_any_element(),
                                        // It outranks a success, as in a row
                                        // of the sidebar.
                                        Some(TabStatus::DoneUnseen) | None if failed => div()
                                            .debug_selector(|| "tab-failed".into())
                                            .size(rems(7. / 16.))
                                            .rounded_full()
                                            .bg(ui::danger())
                                            .into_any_element(),
                                        Some(TabStatus::DoneUnseen) => div()
                                            .size(rems(7. / 16.))
                                            .rounded_full()
                                            .bg(ui::success())
                                            .into_any_element(),
                                        None if kind == PaneKind::Agent => div()
                                            .text_size(rems(13. / 16.))
                                            .line_height(relative(1.))
                                            .text_color(if active {
                                                ui::petal()
                                            } else {
                                                ui::faint()
                                            })
                                            .child("❀")
                                            .into_any_element(),
                                        None => Icon::new(kind.icon())
                                            .small()
                                            .text_color(icon_color)
                                            .into_any_element(),
                                    }),
                            )
                            .child(
                                match self.renaming.as_ref().filter(|r| Some(r.pane) == focused) {
                                    Some(rename) => div()
                                        .w(rems(160. / 16.))
                                        .h(rems(20. / 16.))
                                        .px_1()
                                        .flex()
                                        .items_center()
                                        .rounded(rems(5. / 16.))
                                        .bg(ui::well())
                                        // Clicks in the field edit it rather than the tab.
                                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                            cx.stop_propagation()
                                        })
                                        .on_action(cx.listener(Self::cancel_tab_rename))
                                        .child(Input::new(&rename.input).appearance(false).xsmall())
                                        .into_any_element(),
                                    None => {
                                        let title = title.clone();
                                        div()
                                            .id(("tab-title", tab.id))
                                            .min_w_0()
                                            .max_w(rems(180. / 16.))
                                            .overflow_hidden()
                                            .text_ellipsis()
                                            .whitespace_nowrap()
                                            .when(active, |d| d.font_weight(FontWeight::MEDIUM))
                                            .when(!self.popups_open(), |d| {
                                                let title = title.clone();
                                                d.tooltip(move |window, cx| {
                                                    Tooltip::new(title.clone()).build(window, cx)
                                                })
                                            })
                                            .child(title)
                                            .into_any_element()
                                    }
                                },
                            )
                            .when_some(
                                crate::features::session::todo_style::tab_progress(cx)
                                    .then(|| self.tab_todo(tab))
                                    .flatten(),
                                |d, brief| {
                                    d.child(tab_todo_ring(("tab-todo", tab.id), &brief, 14.))
                                },
                            )
                            .when(count > 1, |d| {
                                d.child(
                                    div()
                                        .h(rems(1.))
                                        .min_w(rems(1.))
                                        .px(rems(4. / 16.))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .rounded(rems(5. / 16.))
                                        .bg(ui::surface_hover().opacity(0.7))
                                        .text_size(rems(10. / 16.))
                                        .line_height(relative(1.))
                                        .text_color(ui::muted())
                                        .child(count.to_string()),
                                )
                            })
                            .child(
                                div()
                                    .id(("close-tab", tab.id))
                                    .role(Role::Button)
                                    .aria_label(close_label.clone())
                                    .size(rems(18. / 16.))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .rounded(rems(5. / 16.))
                                    .text_color(ui::faint())
                                    .invisible()
                                    .group_hover("tab", |s| s.visible())
                                    .hover(|s| s.bg(ui::surface_hover()).text_color(ui::fg()))
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        cx.stop_propagation();
                                        this.close_tab(i, window, cx);
                                    }))
                                    .child(Icon::new(IconName::X).xsmall())
                                    .test_support(),
                            )
                            .when(status == Some(TabStatus::Running), |d| {
                                d.child(ui::tab_work_orbit(rems(8. / 16.), cx.reduce_motion()))
                            })
                            .when(asleep && status.is_none(), |d| {
                                d.child(
                                    div()
                                        .flex_none()
                                        .debug_selector(|| "tab-asleep".into())
                                        .child(
                                            Icon::new(IconName::Moon)
                                                .xsmall()
                                                .text_color(ui::faint()),
                                        ),
                                )
                            });
                        // Tabs keep a readable width (long titles end in …) and the
                        // strip scrolls sideways when they don't all fit, so every tab
                        // stays reachable and the title bar's buttons keep their place.
                        ui::appear(
                            ("tab-in", tab.id),
                            div().flex().flex_none().max_w_full().child(
                                div()
                                    .flex()
                                    .min_w_0()
                                    .max_w(rems(TAB_MAX_WIDTH / 16.))
                                    .child(item.test_support()),
                            ),
                        )
                    }),
            );
        h_flex()
            .id("horizontal-tab-strip")
            .gap(px(2.))
            .flex_1()
            .min_w_0()
            .child(strip)
            .child(
                div()
                    .flex_none()
                    .ml(px(2.))
                    .occlude()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                    .child(
                        title_button("new-tab", IconName::Plus)
                            .debug_selector(|| "title-new-tab".into())
                            .action_tooltip(
                                language::text(cx, "workspace.tabs.new"),
                                &NewTab,
                                None,
                                cx,
                            )
                            .dropdown_menu(move |menu, window, cx| {
                                new_tab_menu(menu, weak.clone(), window, cx)
                            })
                            .on_open_change(|open, window, cx| {
                                crate::features::browser::popover_open("new-tab", *open, window, cx)
                            }),
                    ),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    this.open_empty_area_menu(event.position, window, cx);
                }),
            )
    }

    /// Pane `id`'s drop zone under a drag (`None`: the pointer left it or
    /// nothing lands there). Only this pane's own hint is its to clear.
    fn set_drop_hint(&mut self, id: PaneId, zone: Option<DropZone>, cx: &mut Context<Self>) {
        match zone.map(|zone| (id, zone)) {
            Some(hint) if self.drop_hint != Some(hint) => {
                self.drop_hint = Some(hint);
                cx.notify();
            }
            None if self.drop_hint.is_some_and(|(pane, _)| pane == id) => {
                self.drop_hint = None;
                cx.notify();
            }
            _ => {}
        }
    }

    /// One title-bar button for the focused pane's layout: tile, split,
    /// unsplit and close, each named with its shortcut (the menu takes arrow
    /// keys too).
    pub(super) fn render_layout_menu(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let weak = cx.entity().downgrade();
        let split = self.tab().is_some_and(|tab| tab.state.len() > 1);
        let zoomed = self.tab().and_then(|tab| tab.state.zoomed_pane()).is_some();
        let target: SharedString = self
            .focused_pane()
            .map(|id| self.pane_title(id))
            .unwrap_or_default()
            .trim_end_matches(" •")
            .to_string()
            .into();
        div()
            .debug_selector(|| "title-layout-trigger".into())
            // Clicks here are not title-bar drags.
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                title_button("title-layout", IconName::LayoutDashboard)
                    .tooltip(language::text(cx, "workspace.layout.tooltip"))
                    .dropdown_menu(move |menu, window, cx| {
                        type Act = fn(&mut Workspace, &mut Window, &mut Context<Workspace>);
                        let entry = |icon: IconName,
                                     label: String,
                                     detail: String,
                                     keys: Option<SharedString>,
                                     act: Act| {
                            let weak = weak.clone();
                            PopupMenuItem::element(move |_, _| {
                                menu_row(icon, label.clone(), detail.clone(), keys.clone())
                            })
                            .on_click(move |_, window, cx| {
                                let _ = weak.update(cx, |this, cx| act(this, window, cx));
                            })
                        };
                        let close = {
                            let weak = weak.clone();
                            let target = target.clone();
                            let keys = ui::action_keys(&ClosePane, None, cx);
                            let close_text = language::text(cx, "workspace.layout.close.prefix");
                            PopupMenuItem::element(move |_, _| {
                                h_flex()
                                    .debug_selector(|| "layout-close".into())
                                    .gap_2p5()
                                    .py_0p5()
                                    .w_full()
                                    .child(Icon::new(IconName::X).small().text_color(ui::danger()))
                                    // The title alone truncates, between quotes that
                                    // stay, so a long one (a terminal's
                                    // `user@host:/path`) can't widen the menu; the
                                    // tooltip has it whole. Zero width: only the
                                    // other rows size the menu.
                                    .child(
                                        h_flex()
                                            .id("layout-close-label")
                                            .flex_1()
                                            .w_0()
                                            .whitespace_nowrap()
                                            .text_sm()
                                            .child(format!("{close_text} \u{201c}"))
                                            .child(div().min_w_0().truncate().child(target.clone()))
                                            .child("\u{201d}")
                                            .tooltip({
                                                let target = target.clone();
                                                move |window, cx| {
                                                    Tooltip::new(target.clone()).build(window, cx)
                                                }
                                            }),
                                    )
                                    .when_some(keys.clone(), |d, keys| d.child(ui::kbd(keys)))
                            })
                            .on_click(move |_, window, cx| {
                                let _ = weak.update(cx, |this, cx| {
                                    this.on_close_pane(&ClosePane, window, cx)
                                });
                            })
                        };
                        let menu = menu
                            .min_w(rems(280. / 16.).to_pixels(window.rem_size()))
                            .item(entry(
                                IconName::LayoutDashboard,
                                language::text(cx, "workspace.layout.tile"),
                                language::text(cx, "workspace.layout.tile_why"),
                                ui::action_keys(&TilePane, None, cx),
                                |this, window, cx| this.on_tile_pane(&TilePane, window, cx),
                            ))
                            .item(entry(
                                IconName::Columns2,
                                language::text(cx, "workspace.layout.split_right"),
                                language::text(cx, "workspace.layout.split_right_why"),
                                ui::action_keys(&SplitRight, None, cx),
                                |this, window, cx| {
                                    this.split(SplitAxis::Horizontal, None, false, window, cx)
                                },
                            ))
                            .item(entry(
                                IconName::Rows2,
                                language::text(cx, "workspace.layout.split_down"),
                                language::text(cx, "workspace.layout.split_down_why"),
                                ui::action_keys(&SplitDown, None, cx),
                                |this, window, cx| this.on_split_down(&SplitDown, window, cx),
                            ))
                            .item(entry(
                                IconName::Bot,
                                language::text(cx, "workspace.layout.split_agent"),
                                language::text(cx, "workspace.layout.split_agent_why"),
                                ui::action_keys(&NewAgentPane, None, cx),
                                |this, window, cx| {
                                    this.on_new_agent_pane(&NewAgentPane, window, cx)
                                },
                            ))
                            .item(entry(
                                IconName::SquareTerminal,
                                language::text(cx, "workspace.layout.split_terminal"),
                                language::text(cx, "workspace.layout.split_terminal_why"),
                                ui::action_keys(&NewTerminalPane, None, cx),
                                |this, window, cx| {
                                    this.on_new_terminal_pane(&NewTerminalPane, window, cx)
                                },
                            ));
                        // Back out of a split: only a tab with several panes has one.
                        let menu = if split {
                            menu.separator()
                                .item(entry(
                                    if zoomed {
                                        IconName::Minimize2
                                    } else {
                                        IconName::Maximize2
                                    },
                                    language::text(
                                        cx,
                                        if zoomed {
                                            "workspace.layout.restore_split"
                                        } else {
                                            "workspace.layout.zoom"
                                        },
                                    ),
                                    language::text(
                                        cx,
                                        if zoomed {
                                            "workspace.layout.restore_split_why"
                                        } else {
                                            "workspace.layout.zoom_why"
                                        },
                                    ),
                                    ui::action_keys(&TogglePaneZoom, None, cx),
                                    Workspace::toggle_pane_zoom,
                                ))
                                .item(entry(
                                    IconName::ExternalLink,
                                    language::text(cx, "workspace.layout.move_to_tab"),
                                    language::text(cx, "workspace.layout.move_to_tab_why"),
                                    None,
                                    |this, window, cx| {
                                        if let Some(pane) = this.focused_pane() {
                                            this.move_pane_to_new_tab(pane, None, window, cx)
                                        }
                                    },
                                ))
                                .item(entry(
                                    IconName::Ungroup,
                                    language::text(cx, "workspace.layout.unsplit"),
                                    language::text(cx, "workspace.layout.unsplit_why"),
                                    None,
                                    |this, window, cx| this.unsplit_tab(window, cx),
                                ))
                        } else {
                            menu
                        };
                        menu.separator().item(close)
                    })
                    .on_open_change(|open, window, cx| {
                        crate::features::browser::popover_open("title-layout", *open, window, cx)
                    }),
            )
    }

    pub(super) fn render_screens_menu(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let weak = cx.entity().downgrade();
        let open_screen = matches!(
            self.overlay,
            Some((
                Overlay::Settings(_)
                    | Overlay::Profiles(_)
                    | Overlay::Memory(_)
                    | Overlay::Sessions(_)
                    | Overlay::Providers(_),
                _
            ))
        );
        div()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                title_button("title-screens", IconName::Settings)
                    .selected(open_screen)
                    .action_tooltip(
                        language::text(cx, "workspace.screens.tooltip"),
                        &OpenSettings,
                        None,
                        cx,
                    )
                    .dropdown_menu(move |menu, window, cx| {
                        type Open = fn(&mut Workspace, &mut Window, &mut Context<Workspace>);
                        let entry = |icon: IconName,
                                     label: String,
                                     detail: String,
                                     keys: Option<SharedString>,
                                     open: Open| {
                            let weak = weak.clone();
                            PopupMenuItem::element(move |_, _| {
                                menu_row(icon, label.clone(), detail.clone(), keys.clone())
                            })
                            .on_click(move |_, window, cx| {
                                let _ = weak.update(cx, |this, cx| open(this, window, cx));
                            })
                        };
                        menu.min_w(rems(280. / 16.).to_pixels(window.rem_size()))
                            .item(entry(
                                IconName::Settings,
                                language::text(cx, "workspace.screens.configuration"),
                                language::text(cx, "workspace.screens.configuration_why"),
                                ui::action_keys(&OpenSettings, None, cx),
                                |this, window, cx| this.open_settings(window, cx),
                            ))
                            .item(entry(
                                IconName::Route,
                                language::text(cx, "workspace.screens.profiles"),
                                language::text(cx, "workspace.screens.profiles_why"),
                                None,
                                |this, window, cx| this.open_profiles(window, cx),
                            ))
                            .item(entry(
                                IconName::Brain,
                                language::text(cx, "workspace.screens.memory"),
                                language::text(cx, "workspace.screens.memory_why"),
                                None,
                                |this, window, cx| {
                                    this.open_memory(None, Default::default(), window, cx)
                                },
                            ))
                            .item(entry(
                                IconName::RotateCcwClock,
                                language::text(cx, "workspace.screens.sessions"),
                                language::text(cx, "workspace.screens.sessions_why"),
                                ui::action_keys(&OpenSessions, None, cx),
                                |this, window, cx| this.open_sessions(window, cx),
                            ))
                            .item(entry(
                                IconName::KeyRound,
                                language::text(cx, "workspace.screens.providers"),
                                language::text(cx, "workspace.screens.providers_why"),
                                ui::action_keys(&OpenProviders, None, cx),
                                |this, window, cx| this.open_providers(window, cx),
                            ))
                    })
                    .on_open_change(|open, window, cx| {
                        crate::features::browser::popover_open("title-screens", *open, window, cx)
                    }),
            )
    }

    pub(super) fn render_tree(
        &self,
        tab: &Tab,
        node: &PaneTree<PaneId>,
        path: &mut Vec<bool>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        match node {
            PaneTree::Leaf(id) => self.render_pane(tab, *id, window, cx),
            PaneTree::Split {
                axis,
                ratio,
                first,
                second,
            } => {
                let axis = *axis;
                let horizontal = axis == SplitAxis::Horizontal;
                path.push(false);
                let first = self.render_tree(tab, first, path, window, cx);
                path.pop();
                path.push(true);
                let second = self.render_tree(tab, second, path, window, cx);
                path.pop();
                let key = path
                    .iter()
                    .map(|b| if *b { '1' } else { '0' })
                    .collect::<String>();
                let drag = DividerDrag {
                    tab: tab.id,
                    path: path.clone(),
                };
                let (tab_id, here) = (tab.id, path.clone());
                let cell = |child: AnyElement, share: f32| {
                    div()
                        .flex()
                        // Zero basis, grow by share: the space left after the
                        // divider splits exactly at the ratio.
                        .flex_basis(px(0.))
                        .flex_grow(share)
                        .flex_shrink(1.)
                        .min_w_0()
                        .min_h_0()
                        .when(horizontal, |d| d.h_full())
                        .when(!horizontal, |d| d.w_full())
                        .child(child)
                };
                div()
                    .flex()
                    .size_full()
                    .min_w_0()
                    .min_h_0()
                    .when(horizontal, |d| d.flex_row())
                    .when(!horizontal, |d| d.flex_col())
                    .on_drag_move(cx.listener(
                        move |this, event: &DragMoveEvent<DividerDrag>, _, cx| {
                            let drag = event.drag(cx);
                            if drag.tab != tab_id || drag.path != here {
                                return;
                            }
                            let bounds = event.bounds;
                            let position = event.event.position;
                            let share = if horizontal {
                                (position.x - bounds.left()) / bounds.size.width
                            } else {
                                (position.y - bounds.top()) / bounds.size.height
                            };
                            // Keep both sides at least the minimum pane size
                            // (when the split has room for that at all).
                            let (total, min) = if horizontal {
                                (f32::from(bounds.size.width), MIN_PANE_WIDTH)
                            } else {
                                (f32::from(bounds.size.height), MIN_PANE_HEIGHT)
                            };
                            let bound = min / total.max(1.);
                            let share = if bound < 0.5 {
                                share.clamp(bound, 1. - bound)
                            } else {
                                share
                            };
                            let path = here.clone();
                            if let Some(tab) = this.tab_mut()
                                && tab.id == tab_id
                                && tab
                                    .built_tree_mut()
                                    .is_some_and(|tree| tree.set_ratio(&path, share))
                            {
                                this.schedule_save(cx);
                                cx.notify();
                            }
                        },
                    ))
                    .child(cell(first, *ratio))
                    .child(
                        div()
                            .id(SharedString::from(format!("divider-{}-{key}", tab.id)))
                            .group("divider")
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_center()
                            .when(horizontal, |d| {
                                d.w(px(DIVIDER)).h_full().cursor_col_resize()
                            })
                            .when(!horizontal, |d| {
                                d.h(px(DIVIDER)).w_full().cursor_row_resize()
                            })
                            .on_drag(drag, |_, _, _, cx| cx.new(|_| Invisible))
                            .child(crate::shared::floating::divider_handle(
                                "divider", horizontal,
                            )),
                    )
                    .child(cell(second, 1.0 - *ratio))
                    .into_any_element()
            }
        }
    }

    pub(super) fn render_pane(
        &self,
        tab: &Tab,
        id: PaneId,
        _window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(pane) = self.panes.get(&id) else {
            return div().into_any_element();
        };
        let tiled = tab.state.len() > 1;
        // Pane mode's selection on a card takes the highlight.
        let focused = tiled && tab.focused() == Some(id) && self.pane_mode_card(cx).is_none();
        let title = pane.title.clone();
        let body = div()
            .id(("pane", id))
            .debug_selector(move || {
                if focused {
                    "workspace-focused-pane"
                } else {
                    "workspace-sibling-pane"
                }
                .into()
            })
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .min_w_0()
            .min_h_0()
            .rounded_xl()
            .bg(ui::panel())
            // The edge Panel borders chose (neutral by default, clear when
            // Off); a split's focused pane shows the petal instead. The width
            // stays so focus and setting changes don't shift content.
            .border_1()
            .border_color(if focused {
                ui::petal().opacity(0.45)
            } else {
                crate::shared::panel_borders::edge(cx)
            })
            .overflow_hidden()
            .capture_any_mouse_down(cx.listener(move |this, _, window, cx| {
                if let Some(pane) = this
                    .panes
                    .get(&id)
                    .filter(|p| p.item.kind == PaneKind::Browser)
                {
                    pane.item.focus.focus(window, cx);
                }
                if let Some(tab) = this.tab_mut()
                    && tab.focused() != Some(id)
                    && tab.state.contains(&id)
                {
                    tab.state.set_focused(id);
                    cx.notify();
                }
            }))
            // Dragging a pane over this one: track which zone the pointer is
            // in (only while it's over this pane, and never over itself).
            .on_drag_move(
                cx.listener(move |this, event: &DragMoveEvent<PaneDrag>, _, cx| {
                    let bounds = event.bounds;
                    let position = event.event.position;
                    let zone =
                        (bounds.contains(&position) && event.drag(cx).pane != id).then(|| {
                            let x = (position.x - bounds.left()) / bounds.size.width;
                            let y = (position.y - bounds.top()) / bounds.size.height;
                            DropZone::at(x, y)
                        });
                    this.set_drop_hint(id, zone, cx);
                }),
            )
            .on_drop(cx.listener(move |this, drag: &PaneDrag, window, cx| {
                let zone = this
                    .drop_hint
                    .take()
                    .filter(|(pane, _)| *pane == id)
                    .map_or(DropZone::Center, |(_, zone)| zone);
                this.move_pane(drag.pane, id, zone, window, cx);
            }))
            // Dragging a tab of this workspace (sidebar or tab bar) over this
            // pane: the side it would split, when there is room for it.
            .on_drag_move(
                cx.listener(move |this, event: &DragMoveEvent<TabDrag>, window, cx| {
                    let bounds = event.bounds;
                    let position = event.event.position;
                    let zone = bounds
                        .contains(&position)
                        .then(|| {
                            let x = (position.x - bounds.left()) / bounds.size.width;
                            let y = (position.y - bounds.top()) / bounds.size.height;
                            this.tab_drop_zone(event.drag(cx).tab, id, DropZone::at(x, y), window)
                        })
                        .flatten();
                    this.set_drop_hint(id, zone, cx);
                }),
            )
            .on_drop(cx.listener(move |this, drag: &TabDrag, window, cx| {
                if let Some((_, zone)) = this.drop_hint.take().filter(|(pane, _)| *pane == id) {
                    this.drop_tab_on_pane(drag.tab, id, zone, window, cx);
                }
            }))
            // The pink border alone marks focus: a straight accent line on top
            // can't follow the rounded corners now that panes have no header.
            // Cached: a notify elsewhere (another pane, the chrome) reuses this
            // pane's last frame instead of rebuilding it.
            .child(
                div().flex_1().min_h_0().child(
                    pane.item
                        .view
                        .clone()
                        .cached(StyleRefinement::default().size_full()),
                ),
            )
            // An agent's live indicators, over it: their frames redraw the
            // layer and this window, while the agent's view stays cached.
            .children(
                pane.session
                    .as_ref()
                    .map(|session| session.read(cx).live_layer()),
            )
            .children(
                self.drop_hint
                    .filter(|(pane, _)| *pane == id && cx.has_active_drag())
                    .map(|(_, zone)| drop_overlay(zone)),
            );
        // The grip: a pill straddling the pane's top edge (outside the
        // clipped body); drag it onto another pane's edge to move the pane
        // there, or onto its middle to swap the two.
        let grip = h_flex()
            .absolute()
            // Inside the ~4 px gap under the title bar, not over the tabs.
            .top(rems(-4. / 16.))
            .left_0()
            .right_0()
            .justify_center()
            .child(
                div()
                    .id(("pane-grip", id))
                    .w(rems(34. / 16.))
                    .h(rems(14. / 16.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_full()
                    .bg(ui::surface())
                    .border_1()
                    .border_color(if focused {
                        ui::petal().opacity(0.45)
                    } else {
                        ui::border()
                    })
                    .text_color(ui::faint())
                    .cursor_grab()
                    .invisible()
                    .when(focused, |d| d.visible())
                    .group_hover(SharedString::from(format!("pane-wrap-{id}")), |s| {
                        s.visible()
                    })
                    .hover(|s| s.text_color(ui::fg()).border_color(ui::border_strong()))
                    .on_drag(
                        PaneDrag {
                            pane: id,
                            title: title.clone(),
                        },
                        |drag, _, _, cx| cx.new(|_| DragChip(drag.title.clone())),
                    )
                    .child(Icon::new(IconName::GripHorizontal).xsmall()),
            );
        ui::appear(
            ("pane-in", id),
            div()
                .group(SharedString::from(format!("pane-wrap-{id}")))
                .relative()
                .flex()
                .size_full()
                .child(body)
                .when(tiled && tab.state.zoomed_pane().is_none(), |d| {
                    d.child(grip)
                }),
        )
        .into_any_element()
    }

    /// No workspace yet: the explorer chooses the first one.
    pub(super) fn no_workspace(&self, cx: &mut Context<Self>) -> Div {
        v_flex()
            .items_center()
            .justify_center()
            .gap_3()
            .text_sm()
            .text_color(ui::muted())
            .child(language::text(cx, "workspace.empty.no_workspace"))
            .child(
                ActionButton::new("empty-open-folder")
                    .primary()
                    .small()
                    .icon(Icon::new(IconName::FolderOpen))
                    .label(language::text(cx, "workspace.open_folder"))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.on_open_explorer(&OpenExplorer, window, cx)
                    })),
            )
    }

    pub(super) fn render_body(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        if self.home.is_some() {
            return self.render_command_center(cx);
        }
        match self.tab() {
            Some(tab) => match tab.built_tree() {
                Some(tree) => {
                    if let Some(id) = tab.state.zoomed_pane() {
                        return self.render_pane(tab, id, window, cx);
                    }
                    let mut path = Vec::new();
                    self.render_tree(tab, tree, &mut path, window, cx)
                }
                // `activate` builds the shown tab before it is drawn.
                None => div().into_any_element(),
            },
            None if self.spaces.is_empty() => self.no_workspace(cx).size_full().into_any_element(),
            None => v_flex()
                .size_full()
                .items_center()
                .justify_center()
                .gap_3()
                .text_sm()
                .text_color(ui::muted())
                .child(language::text(cx, "workspace.empty.no_agents"))
                .child(
                    ActionButton::new("empty-new-tab")
                        .primary()
                        .small()
                        .icon(Icon::new(IconName::Plus))
                        .label(language::text(cx, "workspace.empty.open_agent"))
                        .on_click(
                            cx.listener(|this, _, window, cx| this.on_new_tab(&NewTab, window, cx)),
                        ),
                )
                .into_any_element(),
        }
    }
}

/// Height of the title bar's pills, tabs and buttons.
pub(super) const TITLE_ITEM: f32 = 28.;
/// Widest a horizontal tab grows (at 100%); longer titles end in …
const TAB_MAX_WIDTH: f32 = 200.;

/// A quiet square icon button for the title bar.
pub(super) fn title_button(id: &'static str, icon: IconName) -> ActionButton {
    ActionButton::new(id).ghost().xsmall().icon(Icon::new(icon))
}

/// The new-tab menu (Agent, Terminal, Canvas, Tower), shared by the title
/// bar's + and the vertical navigator's.
pub(super) fn new_tab_menu(
    menu: PopupMenu,
    weak: WeakEntity<Workspace>,
    window: &Window,
    cx: &App,
) -> PopupMenu {
    let item = |icon: IconName, label: String, detail: String, keys: Option<SharedString>| {
        PopupMenuItem::element(move |_, _| {
            menu_row(icon, label.clone(), detail.clone(), keys.clone())
        })
    };
    let (agent, terminal, canvas, tower) = (weak.clone(), weak.clone(), weak.clone(), weak);
    menu.min_w(rems(260. / 16.).to_pixels(window.rem_size()))
        .item(
            item(
                IconName::Bot,
                language::text(cx, "workspace.new_tab.agent"),
                language::text(cx, "workspace.new_tab.agent_why"),
                ui::action_keys(&NewTab, None, cx),
            )
            .on_click(move |_, window, cx| {
                let _ = agent.update(cx, |this, cx| this.on_new_tab(&NewTab, window, cx));
            }),
        )
        .item(
            item(
                IconName::SquareTerminal,
                language::text(cx, "workspace.new_tab.terminal"),
                language::text(cx, "workspace.new_tab.terminal_why"),
                ui::action_keys(&NewTerminalTab, None, cx),
            )
            .on_click(move |_, window, cx| {
                let _ = terminal.update(cx, |this, cx| {
                    this.on_new_terminal_tab(&NewTerminalTab, window, cx)
                });
            }),
        )
        .item(
            item(
                IconName::PenTool,
                language::text(cx, "workspace.new_tab.canvas"),
                language::text(cx, "workspace.new_tab.canvas_why"),
                ui::action_keys(&NewCanvasTab, None, cx),
            )
            .on_click(move |_, window, cx| {
                let _ = canvas.update(cx, |this, cx| {
                    this.on_new_canvas_tab(&NewCanvasTab, window, cx)
                });
            }),
        )
        .item(
            item(
                IconName::Building2,
                language::text(cx, "workspace.new_tab.tower"),
                language::text(cx, "workspace.new_tab.tower_why"),
                None,
            )
            .on_click(move |_, window, cx| {
                let _ = tower.update(cx, |this, cx| this.open_tower(window, cx));
            }),
        )
}

/// A two-line menu entry: icon, label, muted description, the keys bound to
/// it (none when `keys` is `None`; see `ui::action_keys`).
pub(super) fn menu_row(
    icon: IconName,
    label: String,
    detail: String,
    keys: Option<SharedString>,
) -> impl IntoElement {
    h_flex()
        .debug_selector({
            let selector = label.clone();
            move || selector
        })
        .gap_2p5()
        .py_0p5()
        .w_full()
        .child(
            div()
                .size(rems(26. / 16.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded_md()
                .border_1()
                .border_color(ui::border_strong())
                .bg(ui::well())
                .text_color(ui::accent_icon())
                .child(Icon::new(icon).small()),
        )
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .child(div().text_sm().text_color(ui::fg()).child(label))
                .child(div().text_xs().text_color(ui::muted()).child(detail)),
        )
        .when_some(keys, |d, keys| d.child(ui::kbd(keys)))
}

/// Where a dragged pane would land on the pane under the pointer: that half
/// for an edge, the whole pane (a swap) in the middle.
fn drop_overlay(zone: DropZone) -> impl IntoElement {
    let area = div()
        .absolute()
        .m(px(6.))
        .rounded_xl()
        .bg(ui::petal().opacity(0.12))
        .border_2()
        .border_color(ui::petal().opacity(0.6));
    let area = match zone {
        DropZone::Left => area.left_0().top_0().bottom_0().w(relative(0.5)),
        DropZone::Right => area.right_0().top_0().bottom_0().w(relative(0.5)),
        DropZone::Top => area.top_0().left_0().right_0().h(relative(0.5)),
        DropZone::Bottom => area.bottom_0().left_0().right_0().h(relative(0.5)),
        DropZone::Center => area.inset_0(),
    };
    ui::popover_in(("pane-drop", zone as usize), area)
}

/// The ring an agent tab carries with Progress on tab on; its tooltip lists
/// the tasks.
pub(super) fn tab_todo_ring(
    id: impl Into<ElementId>,
    brief: &crate::features::session::TodoBrief,
    size: f32,
) -> Stateful<Div> {
    let lines = brief.lines.clone();
    div()
        .id(id)
        .flex_none()
        .size(rems(size / 16.))
        .child(crate::features::session::tab_ring(brief, rems(size / 16.)))
        .tooltip(move |window, cx| Tooltip::new(lines.clone()).build(window, cx))
}

#[cfg(test)]
pub(super) mod tests {
    use std::collections::HashMap;
    use std::rc::Rc;

    use gpui_kit::component::input::InputState;
    use gpui_kit::{AppContext as _, Focusable as _, TestAppContext, WindowOptions};

    use super::super::{
        DevicePanel, Invisible, Music, Notices, Pane, PaneFactories, PaneId, PaneItem, PaneKind,
        PaneTree, SessionView, Space, Tab, TabLayout, TabState, Workspace,
    };

    pub(in crate::features::workspace) fn workspace_window(
        cx: &mut TestAppContext,
    ) -> (gpui_kit::Entity<Workspace>, gpui_kit::VisualTestContext) {
        cx.update(gpui_kit::init);
        cx.update(|cx| {
            // Register every global the workspace render reads, with the
            // inert defaults a test window can't obtain from the real startup.
            crate::shared::themes::init(cx);
            crate::shared::backdrop::init(cx);
            crate::features::browser::init(cx);
            crate::features::app_update::init(cx);
            crate::features::hydration::init(cx);
            cx.set_global(PaneFactories::default());
        });
        let opening = cx.update(|cx| {
            gpui_kit::open_window(WindowOptions::default(), cx, |window, cx| {
                cx.new(|cx| Workspace {
                    spaces: vec![
                        Space::new("A".into(), std::env::temp_dir()),
                        Space::new("B".into(), std::env::temp_dir()),
                    ],
                    current: 0,
                    panes: HashMap::new(),
                    next_id: 0,
                    tab_stamps: HashMap::new(),
                    last_stamp: 0,
                    home: None,
                    welcomed: Default::default(),
                    default_model_read: None,
                    checking_setup: false,
                    rails_motion: Default::default(),
                    command_center: None,
                    overlay: None,
                    floating_terminal: None,
                    web_shown: Default::default(),
                    sidebar: None,
                    sidebar_cwd: None,
                    sidebar_memory_active: false,
                    sidebar_memory: None,
                    sidebar_agents_active: false,
                    sidebar_agents: None,
                    sidebar_history_active: false,
                    sidebar_history: None,
                    history_choices: Vec::new(),
                    layout_profiles: {
                        let mut profiles = crate::features::workspaces::LayoutProfiles::default();
                        profiles.current_mut().sidebar_visible = false;
                        profiles
                    },
                    sidebar_visible: false,
                    tab_layout: TabLayout::Horizontal,
                    tabs_sidebar_motion: Default::default(),
                    files_sidebar_motion: Default::default(),
                    sidebar_compact: false,
                    tabs_sidebar_hidden: false,
                    tabs_sidebar_width: gentle_core::workspaces::SIDEBAR_DEFAULT_WIDTH,
                    files_sidebar_width: gentle_core::workspaces::SIDEBAR_DEFAULT_WIDTH,
                    badge_picker: None,
                    bots: Default::default(),
                    open_menu: None,
                    workspace_rename: None,
                    tab_selection: None,
                    tab_search: cx.new(|cx| InputState::new(window, cx)),
                    save_task: Some(gpui_kit::Task::ready(())),
                    _title_poll: gpui_kit::Task::ready(()),
                    _lifecycle: Vec::new(),
                    shell_check: Default::default(),
                    notices: cx.new(|_| Notices::default()),
                    renaming: None,
                    surge: None,
                    surge_runs: 0,
                    _surge_end: None,
                    stages: Vec::new(),
                    next_stage: 1,
                    opened_outside: Default::default(),
                    canvas_outside: Default::default(),
                    browser_dock_drag: None,
                    browser_dock_room: Default::default(),
                    resume_welcome: None,
                    drop_hint: None,
                    pane_mode: false,
                    pane_mode_focus: cx.focus_handle(),
                    leader: None,
                    selected_machine: None,
                    tab_remote_roots: HashMap::new(),
                    remote_closed: Default::default(),
                    resuming_there: Vec::new(),
                    which_key: None,
                    tab_list: crate::features::workspace::sidebars::TabList::new(cx),
                    closed: Vec::new(),
                    recent_folders: Vec::new(),
                    collapsed_project_groups: Vec::new(),
                    project_group_styles: Vec::new(),
                    group_logos: Default::default(),
                    group_rename: None,
                    machine_spaces: Default::default(),
                    music: cx.new(|cx| Music::new(window, cx)),
                    devices: cx.new(DevicePanel::new),
                    focus: cx.focus_handle(),
                    right_sidebar_focus: cx.focus_handle(),
                })
            })
        });
        let (window_handle, workspace) = cx.foreground_executor().block_test(opening).unwrap();
        (
            workspace,
            gpui_kit::VisualTestContext::from_window(window_handle, cx),
        )
    }

    fn started() -> pi_rpc::Incoming {
        pi_rpc::Incoming::Event(serde_json::json!({ "type": "agent_start" }))
    }

    fn settled(aborted: bool) -> pi_rpc::Incoming {
        pi_rpc::Incoming::Event(serde_json::json!({ "type": "agent_settled", "aborted": aborted }))
    }

    /// `batch` comes from `session`'s backend, and the window follows.
    fn feed(
        session: &gpui_kit::Entity<SessionView>,
        batch: impl IntoIterator<Item = pi_rpc::Incoming>,
        cx: &mut gpui_kit::VisualTestContext,
    ) {
        cx.update(|window, cx| session.update(cx, |view, cx| view.handle_batch(batch, window, cx)));
        cx.run_until_parked();
    }

    /// An agent with no real backend whose tab a terminal's covers.
    fn covered_agent(
        cx: &mut TestAppContext,
    ) -> (
        gpui_kit::Entity<Workspace>,
        gpui_kit::VisualTestContext,
        PaneId,
        gpui_kit::Entity<SessionView>,
    ) {
        let (workspace, mut cx) = workspace_window(cx);
        let (agent, session) = cx.update(|window, cx| {
            cx.set_global(crate::features::session::InertTestBackend(
                Default::default(),
            ));
            cx.set_global(PaneFactories {
                terminal: Some(Rc::new(|_, _, cx| PaneItem {
                    kind: PaneKind::Terminal,
                    view: cx.new(|_| Invisible).into(),
                    focus: cx.focus_handle(),
                    title: Rc::new(|_| "Terminal".into()),
                    unsaved: None,
                })),
                ..Default::default()
            });
            workspace.update(cx, |ws, cx| {
                let root = ws.root();
                ws.open_tab(PaneKind::Agent, root.clone(), None, None, window, cx);
                let agent = ws.focused_pane().unwrap();
                let session = ws.active_session().unwrap();
                ws.open_tab(PaneKind::Terminal, root, None, None, window, cx);
                (agent, session)
            })
        });
        cx.run_until_parked();
        (workspace, cx, agent, session)
    }

    /// Issue #586 (review): only a run that finished is finished. A backend
    /// that dies mid-run and a run the person stopped leave no mark, whether
    /// or not the window saw them running; a run that settles does.
    #[gpui::test]
    fn only_a_finished_run_marks_its_tab(cx: &mut TestAppContext) {
        if isolated("features::workspace::view::tests::only_a_finished_run_marks_its_tab") {
            return;
        }
        let (workspace, mut cx, agent, session) = covered_agent(cx);
        let marked = |cx: &mut gpui_kit::VisualTestContext| {
            workspace.read_with(cx, |ws, _| ws.panes[&agent].done_unseen)
        };
        feed(&session, [started()], &mut cx);
        feed(&session, [settled(false)], &mut cx);
        assert!(marked(&mut cx), "a run that settled finished");

        // By the count, not the mark: a dead agent's is hidden anyway.
        let finished = |cx: &mut gpui_kit::VisualTestContext| {
            session.read_with(cx, |session, _| session.last_finished().0)
        };
        let died = || pi_rpc::Incoming::Exited(Some(1));
        let mut wrong = Vec::new();
        for (what, end) in [
            ("stopped", (|| settled(true)) as fn() -> pi_rpc::Incoming),
            ("died", died),
        ] {
            for one_batch in [true, false] {
                let before = finished(&mut cx);
                if one_batch {
                    feed(&session, [started(), end()], &mut cx);
                } else {
                    feed(&session, [started()], &mut cx);
                    workspace.read_with(&cx, |ws, _| assert!(ws.panes[&agent].running));
                    feed(&session, [end()], &mut cx);
                }
                if finished(&mut cx) != before {
                    wrong.push((what, one_batch));
                }
            }
        }
        assert_eq!(wrong, [], "(what, in one batch) counted as finished");
    }

    /// A run that ends while the Command center shows stays unseen: its pane
    /// is behind it. Coming back to the pane clears the mark.
    #[gpui::test]
    fn a_run_that_ends_behind_the_command_center_stays_unseen(cx: &mut TestAppContext) {
        if isolated(
            "features::workspace::view::tests::a_run_that_ends_behind_the_command_center_stays_unseen",
        ) {
            return;
        }
        let (workspace, mut cx, agent, session) = covered_agent(cx);
        cx.update(|window, cx| {
            window.activate_window();
            workspace.update(cx, |ws, cx| {
                ws.reveal_pane(agent, window, cx);
                ws.show_command_center(window, cx);
            })
        });
        cx.run_until_parked();
        feed(&session, [started()], &mut cx);
        feed(&session, [settled(false)], &mut cx);
        cx.update(|window, cx| {
            let _ = window.draw(cx);
            assert_eq!(workspace.read(cx).seen_pane(window, cx), None);
        });
        assert!(workspace.read_with(&cx, |ws, _| ws.panes[&agent].done_unseen));
        cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| ws.reveal_pane(agent, window, cx));
            let _ = window.draw(cx);
        });
        cx.run_until_parked();
        assert!(!workspace.read_with(&cx, |ws, _| ws.panes[&agent].done_unseen));
    }

    /// Issue #586 (review): an agent with a process of its own that finished
    /// unseen shows no success once that process stopped, failing, or
    /// couldn't start again: neither its tab, its row nor its workspace,
    /// by itself (no title poll here). An exit with 0 is no failure, as for
    /// a server; a session its server runs goes by the
    /// server's list, not by what happens to the link to it.
    #[cfg(unix)]
    #[gpui::test]
    fn an_agent_that_failed_shows_no_success(cx: &mut TestAppContext) {
        use super::super::render::tests::drawn_workspace;
        use gentle_core::tab_attention::TabStatus;
        use pi_rpc::Incoming;
        if isolated("features::workspace::view::tests::an_agent_that_failed_shows_no_success") {
            return;
        }
        cx.executor().allow_parking();
        let mut wrong = Vec::new();
        for (what, served, event) in [
            ("exited 0", false, Some(Incoming::Exited(Some(0)))),
            ("exited 7", false, Some(Incoming::Exited(Some(7)))),
            ("exited, code unknown", false, Some(Incoming::Exited(None))),
            ("cannot start", false, None),
            ("folder missing", false, None),
            (
                "served, reconnecting",
                true,
                Some(Incoming::Event(
                    serde_json::json!({"type": pi_rpc::remote::RECONNECTING}),
                )),
            ),
            (
                "served, no longer followed",
                true,
                Some(Incoming::Exited(None)),
            ),
        ] {
            let dir = crate::TestDir::new();
            let cwd = dir.0.join("app");
            std::fs::create_dir(&cwd).unwrap();
            let (workspace, mut cx) =
                drawn_workspace(cx, Space::new("app".into(), cwd.clone()), 1280., 1.);
            let (agent, session) = cx.update(|window, cx| {
                cx.set_global(crate::features::session::InertTestBackend(
                    Default::default(),
                ));
                cx.set_global(PaneFactories {
                    terminal: Some(Rc::new(|_, _, cx| PaneItem {
                        kind: PaneKind::Terminal,
                        view: cx.new(|_| Invisible).into(),
                        focus: cx.focus_handle(),
                        title: Rc::new(|_| "Terminal".into()),
                        unsaved: None,
                    })),
                    ..Default::default()
                });
                workspace.update(cx, |ws, cx| {
                    let agent = ws.new_agent_pane(cwd.clone(), None, None, false, window, cx);
                    let session = ws.panes[&agent].session.clone().unwrap();
                    session.update(cx, |session, _| {
                        use gentle_core::backend::Backend;
                        session.set_fork_backend(if served {
                            Backend::Local
                        } else {
                            let launcher = dir.0.join("no-such-launcher");
                            Backend::Command {
                                prefix: vec![launcher.display().to_string()],
                            }
                        });
                        session.follow_served(served.then(|| "s".into()));
                    });
                    ws.push_pane_tab(agent, window, cx);
                    ws.open_tab(PaneKind::Terminal, cwd.clone(), None, None, window, cx);
                    ws.set_tab_layout(TabLayout::Vertical, cx);
                    (agent, session)
                })
            });
            feed(&session, [started(), settled(false)], &mut cx);
            let shown = |cx: &mut gpui_kit::VisualTestContext| {
                let drawn = cx.debug_bounds("agent-status-done").is_some();
                workspace.read_with(cx, |ws, cx| {
                    let space = &ws.spaces[0];
                    let tab = space.tabs.iter().find(|tab| tab.focused() == Some(agent));
                    let rows = ws.sidebar_tabs(0, cx);
                    let row = rows.iter().find(|row| row.pane == Some(agent)).unwrap();
                    let done = [
                        ws.strip_status(tab.unwrap(), cx) == Some(TabStatus::DoneUnseen),
                        row.done_unseen,
                        ws.space_activity(space, cx).done == 1,
                        drawn,
                    ];
                    (done, row.failed)
                })
            };
            assert_eq!(shown(&mut cx), ([true; 4], false), "{what}: finished");

            if let Some(event) = event {
                feed(&session, [event], &mut cx);
            } else {
                if what == "folder missing" {
                    std::fs::rename(&cwd, dir.0.join("moved")).unwrap();
                }
                cx.update(|window, cx| {
                    cx.remove_global::<crate::features::session::InertTestBackend>();
                    session.update(cx, |session, cx| session.restart_for_update(window, cx))
                });
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
                while !session.read_with(&cx, |session, _| session.backend_settled()) {
                    assert!(std::time::Instant::now() < deadline, "{what}: starting");
                    std::thread::sleep(std::time::Duration::from_millis(5));
                    cx.run_until_parked();
                }
            }
            let is = shown(&mut cx);
            let fine = served || what == "exited 0";
            if is != ([fine; 4], !fine) {
                wrong.push((what, is));
            }
        }
        assert_eq!(
            wrong,
            [],
            "([strip, row, workspace, drawn] finished, red row)"
        );
    }

    /// Issue #586 (review): a tab saved with a session of this machine's
    /// server starts a process of its own when agents now run elsewhere. Its
    /// mark goes by that process, not by the session it kept the id of: gone
    /// when it crashes, until a run finishes after it started again.
    #[cfg(unix)]
    #[gpui::test]
    fn a_restored_tabs_own_agent_answers_for_its_mark(cx: &mut TestAppContext) {
        use super::super::render::tests::drawn_workspace;
        use crate::features::remote;
        use crate::features::workspaces::{SavedPane, SavedTab};
        use gentle_core::tab_attention::TabStatus;
        use pi_rpc::remote::relay::{Activity as Listed, SessionInfo};
        use std::os::unix::fs::PermissionsExt as _;
        if isolated(
            "features::workspace::view::tests::a_restored_tabs_own_agent_answers_for_its_mark",
        ) {
            return;
        }
        cx.executor().allow_parking();
        let dir = crate::TestDir::new();
        // Where such a process is started.
        std::fs::create_dir_all(std::env::var_os("HOME").unwrap()).unwrap();
        // It names one conversation, and dies when that is renamed "crash".
        let program = dir.0.join("agent");
        std::fs::write(
            &program,
            r#"#!/bin/sh
PATH=/usr/bin:/bin
case " $* " in *' rpc '*) ;; *) exit 1 ;; esac
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id":"\([^"]*\)".*/\1/p')
  data='{}'
  case "$line" in
    *'"crash"'*) exit 7 ;;
    *'"get_state"'*) data='{"sessionId":"a","sessionFile":"a.jsonl"}' ;;
  esac
  printf '{"type":"response","id":"%s","success":true,"data":%s}\n' "$id" "$data"
done
"#,
        )
        .unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o700)).unwrap();
        crate::features::backend::save(&gentle_core::backend::Backend::Command {
            prefix: vec![program.display().to_string()],
        })
        .unwrap();

        let mut space = Space::new("app".into(), dir.0.clone());
        space.tabs.push(Tab {
            id: 1,
            pinned: false,
            state: TabState::Unbuilt(SavedTab {
                layout: PaneTree::Leaf(SavedPane {
                    kind: PaneKind::Agent,
                    cwd: dir.0.clone(),
                    path: None,
                    session: None,
                    title: Some("kept".into()),
                    served: Some("kept".into()),
                    agent: None,
                }),
                pinned: false,
                focused: 0,
                stamps: Default::default(),
            }),
        });
        let (workspace, mut cx) = drawn_workspace(cx, space, 1280., 1.);
        let wait = |what: &str,
                    cx: &mut gpui_kit::VisualTestContext,
                    done: &dyn Fn(&SessionView) -> bool,
                    session: &gpui_kit::Entity<SessionView>| {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            while !session.read_with(cx, |session, _| done(session)) {
                assert!(std::time::Instant::now() < deadline, "{what}");
                std::thread::sleep(std::time::Duration::from_millis(5));
                cx.run_until_parked();
            }
            cx.run_until_parked();
        };
        let up = |session: &SessionView| session.live_session_file().is_some();
        let (agent, session) = cx.update(|window, cx| {
            remote::load(Some(dir.0.join("s")), Some(dir.0.join("r")), false, cx);
            workspace.update(cx, |ws, cx| {
                ws.activate(0, window, cx);
                (ws.focused_pane().unwrap(), ws.active_session().unwrap())
            })
        });
        wait("no start", &mut cx, &up, &session);
        cx.update(|window, cx| {
            cx.set_global(PaneFactories {
                terminal: Some(Rc::new(|_, _, cx| PaneItem {
                    kind: PaneKind::Terminal,
                    view: cx.new(|_| Invisible).into(),
                    focus: cx.focus_handle(),
                    title: Rc::new(|_| "Terminal".into()),
                    unsaved: None,
                })),
                ..Default::default()
            });
            workspace.update(cx, |ws, cx| {
                ws.open_tab(PaneKind::Terminal, dir.0.clone(), None, None, window, cx);
                ws.set_tab_layout(TabLayout::Vertical, cx);
            })
        });
        feed(&session, [started(), settled(false)], &mut cx);
        let list = |state: Listed, cx: &mut gpui_kit::VisualTestContext| {
            let (ours, _theirs) = std::os::unix::net::UnixStream::pair().unwrap();
            let connection =
                pi_rpc::remote::Connection::plain(pi_rpc::remote::Stream::Unix(ours), "h".into())
                    .unwrap();
            let kept = SessionInfo {
                activity: Some(state),
                ..SessionInfo::named("kept", "kept")
            };
            cx.update(|_, cx| {
                remote::serve_this_machine(connection, vec![kept], cx);
                cx.refresh_windows();
            });
            cx.run_until_parked();
        };
        // In the strip, the workspace and drawn, and whether its row is red.
        let shown = |cx: &mut gpui_kit::VisualTestContext| {
            let drawn = cx.debug_bounds("agent-status-done").is_some();
            workspace.read_with(cx, |ws, cx| {
                let space = &ws.spaces[0];
                assert_eq!(
                    ws.panes[&agent].session.as_ref().unwrap().read(cx).served(),
                    Some("kept"),
                    "what the tab saves stays"
                );
                let rows = ws.sidebar_tabs(0, cx);
                let row = rows.iter().find(|row| row.pane == Some(agent)).unwrap();
                (
                    [
                        ws.strip_status(&space.tabs[0], cx) == Some(TabStatus::DoneUnseen),
                        ws.space_activity(space, cx).done == 1,
                        drawn,
                    ],
                    row.failed,
                )
            })
        };
        let (marked, unmarked) = (([true; 3], false), ([false; 3], false));
        let mut wrong = Vec::new();
        let mut check = |what, want, cx: &mut gpui_kit::VisualTestContext| {
            let is = shown(cx);
            if is != want {
                wrong.push((what, is));
            }
        };

        check("finished", marked, &mut cx);
        list(Listed::Error, &mut cx);
        check("the old session listed failed", marked, &mut cx);
        list(Listed::Idle, &mut cx);
        session.update(&mut cx, |session, cx| session.rename("crash".into(), cx));
        wait("alive", &mut cx, &|session| !up(session), &session);
        check("its process crashed", ([false; 3], true), &mut cx);
        session.update_in(&mut cx, |session, window, cx| {
            session.restart_for_update(window, cx)
        });
        wait("no restart", &mut cx, &up, &session);
        check("it runs again, before any run", unmarked, &mut cx);
        feed(&session, [started(), settled(false)], &mut cx);
        check("it finishes again", marked, &mut cx);
        assert_eq!(wrong, [], "([strip, workspace, drawn] finished, red row)");
    }

    /// Issue #586 (review): the workspaces change under an open switcher
    /// (`gsd workspace` in a terminal, say),
    /// then an agent fails. Only that agent's row loses its "finished": each
    /// of the others keeps the one of the workspace it names.
    #[gpui::test]
    fn an_open_switcher_keeps_each_badge_on_its_workspace(cx: &mut TestAppContext) {
        use super::super::render::tests::drawn_workspaces;
        use crate::features::workspace::{Category, Overlay};
        use gentle_core::backend::Backend;
        use gentle_core::workspace_commands::Command;
        use gpui_kit::{Context, Window};
        if isolated(
            "features::workspace::view::tests::an_open_switcher_keeps_each_badge_on_its_workspace",
        ) {
            return;
        }
        type Change = fn(&mut Workspace, &mut Window, &mut Context<Workspace>);
        let changes: [(&str, Change); 6] = [
            ("nothing", |_, _, _| {}),
            ("one above removed", |ws, window, cx| {
                let (name, force) = ("a".into(), true);
                ws.workspace_command(Command::Remove { name, force }, window, cx)
                    .unwrap();
            }),
            ("the finished one removed", |ws, window, cx| {
                ws.delete_workspace(2, window, cx)
            }),
            ("reordered", |ws, window, cx| {
                ws.apply_workspace_order(&[2, 0, 1, 3, 4], window, cx)
            }),
            ("one added, one renamed", |ws, _, cx| {
                ws.spaces.insert(1, Space::new("new".into(), ws.root()));
                ws.rename_workspace(3, "renamed".into(), cx);
            }),
            ("two with one name", |ws, _, _| {
                ws.spaces[1].name = ws.spaces[2].name.clone()
            }),
        ];
        let mut wrong = Vec::new();
        for (what, change) in changes {
            // The third and the last finish a run unseen; the last fails.
            let spaces = ["shown", "a", "b", "c", "d"]
                .map(|name| Space::new(name.into(), std::env::temp_dir()));
            let (workspace, mut cx) = drawn_workspaces(cx, spaces.into(), 0, 1280., 1.);
            let agents = cx.update(|window, cx| {
                cx.set_global(crate::features::session::InertTestBackend(
                    Default::default(),
                ));
                workspace.update(cx, |ws, cx| {
                    [2, 4].map(|space| {
                        let root = ws.root();
                        let pane = ws.new_agent_pane(root, None, None, false, window, cx);
                        let agent = ws.panes[&pane].session.clone().unwrap();
                        agent.update(cx, |agent, _| {
                            agent.set_fork_backend(Backend::Command {
                                prefix: vec!["elsewhere".into()],
                            })
                        });
                        ws.spaces[space].tabs.push(Tab {
                            id: space,
                            pinned: false,
                            state: TabState::Built {
                                tree: PaneTree::Leaf(pane),
                                focused: pane,
                                zoomed: false,
                            },
                        });
                        agent
                    })
                })
            });
            for agent in &agents {
                feed(agent, [started(), settled(false)], &mut cx);
            }
            cx.update(|window, cx| {
                workspace.update(cx, |ws, cx| {
                    ws.open_palette(Category::Workspaces, window, cx)
                })
            });
            cx.run_until_parked();
            let badges = |cx: &mut gpui_kit::VisualTestContext| -> Vec<usize> {
                let selectors = [
                    "palette-activity-0",
                    "palette-activity-1",
                    "palette-activity-2",
                    "palette-activity-3",
                    "palette-activity-4",
                    "palette-activity-5",
                ];
                (0..selectors.len())
                    .filter(|at| cx.debug_bounds(selectors[*at]).is_some())
                    .collect()
            };
            assert_eq!(badges(&mut cx), [2, 4], "{what}: finished");

            cx.update(|window, cx| workspace.update(cx, |ws, cx| change(ws, window, cx)));
            cx.run_until_parked();
            feed(&agents[1], [pi_rpc::Incoming::Exited(Some(7))], &mut cx);
            workspace.read_with(&cx, |ws, _| {
                assert!(matches!(ws.overlay, Some((Overlay::Palette(_), _))));
            });
            let is = badges(&mut cx);
            if is != [2] {
                wrong.push((what, is));
            }
        }
        assert_eq!(wrong, [], "rows still finished");
    }

    /// Issue #586 (review): the mark is the last finished run's, while its
    /// conversation is the one shown and until the pane is seen. Each row
    /// drives a covered agent (a real backend, answering from files) and says
    /// whether it is marked and which conversation it shows.
    #[cfg(unix)]
    #[gpui::test]
    fn the_mark_follows_the_finished_conversation(cx: &mut TestAppContext) {
        use crate::features::workspace::{ForkEvent, ForkView, Overlay};
        use gpui_kit::{Entity, VisualTestContext};
        use serde_json::json;
        if isolated("features::workspace::view::tests::the_mark_follows_the_finished_conversation")
        {
            return;
        }

        /// It answers `get_state` with `state` and a switch with `switch`
        /// (refused without that file) once `go` is there, or `once` for one
        /// switch, and the switch after that with `then`, if any. It stops waiting when
        /// the test's folder goes, or the test itself: a killed one leaves it.
        const BACKEND: &str = r#"PATH=/usr/bin:/bin
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id":"\([^"]*\)".*/\1/p')
  ok=true; data='{}'
  case "$line" in
    *'"get_state"'*) data=$(cat "$1/state") ;;
    *'"get_fork_messages"'*) data='{"messages":[{"entryId":"e","text":"hello"}]}' ;;
    *'"new_session"'*|*'"switch_session"'*|*'"fork"'*)
      while kill -0 $PPID 2>/dev/null && [ -d "$1" ] && [ ! -e "$1/go" ] && ! mv "$1/once" "$1/used" 2>/dev/null; do sleep 0.01; done
      data=$(cat "$1/switch" 2>/dev/null) || { ok=false; data='{}'; }
      [ ! -e "$1/then" ] || mv "$1/then" "$1/switch" ;;
  esac
  printf '{"type":"response","id":"%s","success":%s,"error":"refused","data":%s}\n' "$id" "$ok" "$data"
done"#;

        struct Agent {
            dir: crate::TestDir,
            workspace: Entity<Workspace>,
            cx: VisualTestContext,
            pane: PaneId,
            session: Entity<SessionView>,
            barriers: usize,
        }
        impl Agent {
            fn new(cx: &mut TestAppContext) -> Self {
                let mut agent = Self::starting(cx);
                agent.start();
                agent
            }
            /// Its backend isn't up yet.
            fn starting(cx: &mut TestAppContext) -> Self {
                cx.executor().allow_parking();
                let (workspace, cx, pane, session) = covered_agent(cx);
                Self {
                    dir: crate::TestDir::new(),
                    workspace,
                    cx,
                    pane,
                    session,
                    barriers: 0,
                }
            }
            fn start(&mut self) {
                let spec = pi_rpc::LaunchSpec {
                    program: "/bin/sh".into(),
                    args: ["-c", BACKEND, "sh", &self.dir.0.to_string_lossy()]
                        .map(String::from)
                        .into(),
                    cwd: self.dir.0.clone(),
                    env: Vec::new(),
                    launcher: "/bin/sh".into(),
                    bundled: None,
                };
                self.session.update_in(&mut self.cx, |view, window, cx| {
                    view.start_stand_in(&spec, window, cx)
                });
            }
            /// An error from the conversation shown, behind the bell.
            fn notice(&mut self) {
                self.feed([pi_rpc::Incoming::Ui(
                    serde_json::from_value(json!({"id": "n", "method": "notify",
                        "message": "from A", "notifyType": "error"}))
                    .unwrap(),
                )]);
            }
            /// Whether that notice still opens its conversation.
            fn reach(&self) -> crate::features::notices::Reach {
                self.workspace.read_with(&self.cx, |ws, cx| {
                    let notices = ws.notices.read(cx);
                    let notice = notices.iter().find(|notice| notice.message == "from A");
                    ws.notice_reach(&notice.unwrap().origin.unwrap())
                })
            }
            fn write(&self, file: &str, text: &str) {
                std::fs::write(self.dir.0.join(file), text).unwrap();
            }
            fn finish(&mut self) {
                feed(&self.session, [started(), settled(false)], &mut self.cx);
            }
            fn snapshot(id: &str, text: &str) -> pi_rpc::Incoming {
                pi_rpc::Incoming::Event(json!({"type": pi_rpc::remote::SNAPSHOT,
                    "messages": [{"role": "user", "content": text}, {"role": "user", "content": text}],
                    "state": {"sessionId": id}}))
            }
            fn feed(&mut self, batch: impl IntoIterator<Item = pi_rpc::Incoming>) {
                feed(&self.session, batch, &mut self.cx);
            }
            /// Everything asked so far is answered, and what those answers ask.
            fn settle(&mut self) {
                for _ in 0..2 {
                    self.barriers += 1;
                    let name = format!("barrier {}", self.barriers);
                    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
                    while self.session.read_with(&self.cx, |view, _| view.title()) != name {
                        assert!(std::time::Instant::now() < deadline, "no answer");
                        // Again each time: a `get_state` answer takes the name away.
                        self.session
                            .update(&mut self.cx, |view, cx| view.rename(name.clone(), cx));
                        std::thread::sleep(std::time::Duration::from_millis(20));
                        self.cx.run_until_parked();
                    }
                }
            }
            /// A `/new` that lands on session `id`.
            fn new_session(&mut self, id: &str) {
                self.write(
                    "state",
                    &json!({"sessionId": id, "sessionFile": id}).to_string(),
                );
                self.write("switch", r#"{"cancelled":false}"#);
                self.write("go", "");
                self.session.update_in(&mut self.cx, |view, window, cx| {
                    view.new_session(window, cx)
                });
                self.settle();
                std::fs::rename(self.dir.0.join("go"), self.dir.0.join("gone")).unwrap();
            }
            /// Ask for another conversation: `/new`, a `/resume` or a fork.
            fn ask(&mut self, how: &str) {
                let session = self.session.clone();
                match how {
                    "new" => session.update_in(&mut self.cx, |view, window, cx| {
                        view.new_session(window, cx)
                    }),
                    "resume" => session.update(&mut self.cx, |view, cx| {
                        view.open_session("other".into(), cx)
                    }),
                    _ => {
                        let workspace = self.workspace.clone();
                        self.cx.update(|window, cx| {
                            let view = cx.new(|cx| ForkView::new(session, window, cx));
                            view.update(cx, |view, cx| view.load(cx));
                            let quiet = cx.subscribe(&view, |_, _: &ForkEvent, _| {});
                            workspace.update(cx, |ws, _| {
                                ws.overlay = Some((Overlay::Fork(view), quiet))
                            });
                        });
                        self.settle();
                        for button in ["fork-message-0", "fork-create"] {
                            self.draw();
                            let at = self.cx.debug_bounds(button).expect(button).center();
                            self.cx.simulate_click(at, gpui_kit::Modifiers::none());
                        }
                    }
                }
            }
            fn draw(&mut self) {
                self.cx.run_until_parked();
                self.cx.update(|window, cx| {
                    let _ = window.draw(cx);
                });
            }
            /// Show tab `index` (0: the agent's), as a person sees it.
            fn show(&mut self, index: usize) {
                let workspace = self.workspace.clone();
                self.cx.update(|window, cx| {
                    window.activate_window();
                    workspace.update(cx, |ws, cx| ws.activate(index, window, cx));
                });
                self.draw();
            }
            /// The mark and the conversation, after a refresh of the window.
            fn shown(&mut self) -> (bool, u64) {
                self.workspace.update(&mut self.cx, |ws, cx| {
                    ws.refresh_titles(cx);
                    let pane = &ws.panes[&self.pane];
                    (pane.done_unseen, pane.conversation)
                })
            }
        }

        let (mut rows, mut reached) = (Vec::new(), Vec::new());

        let mut agent = Agent::new(cx);
        agent.feed([Agent::snapshot("a", "hello")]);
        agent.feed([Agent::snapshot("b", "hello"), started(), settled(false)]);
        rows.push((
            "1. B arrives and finishes in one batch",
            agent.shown(),
            (true, 1),
        ));

        let mut agent = Agent::new(cx);
        agent.feed([Agent::snapshot("a", "hello")]);
        agent.feed([started(), settled(false), Agent::snapshot("b", "hello")]);
        rows.push((
            "2. A finishes and B arrives in one batch",
            agent.shown(),
            (false, 1),
        ));

        for (what, answer, ask) in [
            ("3. /new cancelled", Some(r#"{"cancelled":true}"#), "new"),
            ("3. /new refused", None, "new"),
            (
                "3. /resume cancelled",
                Some(r#"{"cancelled":true}"#),
                "resume",
            ),
            ("3. fork cancelled", Some(r#"{"cancelled":true}"#), "fork"),
        ] {
            let mut agent = Agent::new(cx);
            agent.new_session("a");
            agent.finish();
            assert_eq!(agent.shown(), (true, 1), "{what}: marked");
            std::fs::remove_file(agent.dir.0.join("switch")).unwrap();
            if let Some(answer) = answer {
                agent.write("switch", answer);
            }
            agent.ask(ask);
            // The pane hears of it with the session's next change.
            let session = agent.session.read_with(&agent.cx, |s, _| s.conversation());
            assert_eq!((agent.shown().0, session), (false, 2), "{what}: asked");
            agent.write("go", "");
            agent.settle();
            rows.push((what, agent.shown(), (true, 1)));
        }

        let mut agent = Agent::new(cx);
        agent.write("switch", r#"{"cancelled":true}"#);
        let session = agent.session.clone();
        session.update_in(&mut agent.cx, |view, window, cx| {
            view.new_session(window, cx)
        });
        agent.finish();
        agent.write("go", "");
        agent.settle();
        rows.push((
            "3. A finishes before its /new is cancelled",
            agent.shown(),
            (true, 0),
        ));

        for (what, later, ask) in [
            (
                "3. A finishes before its /new succeeds",
                "3. /new's own run",
                "new",
            ),
            (
                "3. A finishes before its /resume succeeds",
                "3. /resume's own run",
                "resume",
            ),
            (
                "3. A finishes before its fork succeeds",
                "3. the fork's own run",
                "fork",
            ),
        ] {
            let mut agent = Agent::new(cx);
            agent.new_session("a");
            agent.ask(ask);
            agent.finish();
            agent.write("state", r#"{"sessionId":"b","sessionFile":"b"}"#);
            agent.write("go", "");
            agent.settle();
            rows.push((what, agent.shown(), (false, 2)));
            agent.finish();
            rows.push((later, agent.shown(), (true, 2)));
        }

        let mut agent = Agent::new(cx);
        agent.write("switch", r#"{"cancelled":false}"#);
        agent.write("then", r#"{"cancelled":true}"#);
        agent.ask("new");
        agent.ask("new");
        agent.finish();
        agent.write("go", "");
        agent.settle();
        rows.push((
            "3. A finishes before two /new, the second cancelled",
            agent.shown(),
            (false, 1),
        ));

        for (what, asked) in [
            ("3. two /new, cancelled", 2),
            ("3. three /new, cancelled", 3),
        ] {
            let mut agent = Agent::new(cx);
            agent.write("switch", r#"{"cancelled":true}"#);
            agent.notice();
            agent.ask("new");
            let session = agent.session.clone();
            session.update(&mut agent.cx, |view, cx| view.rename("first".into(), cx));
            agent.ask("new");
            agent.finish();
            if asked == 3 {
                // Asked once the first is cancelled, the second still pending.
                agent.write("once", "");
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
                while agent.session.read_with(&agent.cx, |view, _| view.title()) != "first" {
                    assert!(std::time::Instant::now() < deadline, "no answer");
                    std::thread::sleep(std::time::Duration::from_millis(5));
                    agent.cx.run_until_parked();
                }
                agent.ask("new");
            }
            agent.write("go", "");
            agent.settle();
            rows.push((what, agent.shown(), (true, 0)));
            reached.push((what, agent.reach()));
        }

        for (what, ask) in [
            ("8. /new asked before the backend is up", "new"),
            ("8. /resume asked before the backend is up", "resume"),
        ] {
            let mut agent = Agent::starting(cx);
            agent.notice();
            agent.ask(ask);
            agent.start();
            agent.settle();
            agent.finish();
            rows.push((what, agent.shown(), (true, 0)));
            reached.push((what, agent.reach()));
        }

        let mut agent = Agent::new(cx);
        agent.notice();
        agent.finish();
        agent.ask("new");
        // Before the failed answer of the `/new`, which is then dropped.
        agent.feed([pi_rpc::Incoming::Exited(Some(1))]);
        let what = "8. the backend exits with a /new pending";
        // No success while it is down, but still the same conversation.
        rows.push((what, agent.shown(), (false, 0)));
        reached.push((what, agent.reach()));
        agent.session.update_in(&mut agent.cx, |view, window, cx| {
            view.restart_for_update(window, cx)
        });
        agent.start();
        agent.settle();
        agent.finish();
        let what = "8. it restarted on the same session";
        rows.push((what, agent.shown(), (true, 0)));
        reached.push((what, agent.reach()));

        let mut agent = Agent::new(cx);
        agent.new_session("other");
        agent.finish();
        agent.write("go", "");
        agent.ask("resume");
        agent.settle();
        rows.push(("3. /resume of the one shown", agent.shown(), (true, 1)));

        let mut agent = Agent::new(cx);
        agent.feed([Agent::snapshot("a", "hello")]);
        agent.new_session("b");
        agent.finish();
        agent.feed([Agent::snapshot("b", "hello")]);
        rows.push(("4. reconnected to B after /new", agent.shown(), (true, 1)));

        let mut agent = Agent::new(cx);
        agent.new_session("a");
        agent.finish();
        agent.feed([Agent::snapshot("b", "hello")]);
        rows.push((
            "5. another client switched A to B",
            agent.shown(),
            (false, 2),
        ));

        let mut agent = Agent::new(cx);
        agent.feed([Agent::snapshot("a", "hello")]);
        agent.finish();
        let session = agent.session.clone();
        session.update_in(&mut agent.cx, |view, window, cx| {
            view.new_session(window, cx)
        });
        agent.feed([Agent::snapshot("b", "hello")]);
        agent.write("go", "");
        agent.settle();
        rows.push((
            "5. B's snapshot, then the lost /new fails",
            agent.shown(),
            (false, 2),
        ));

        let mut agent = Agent::new(cx);
        agent.finish();
        assert_eq!(agent.shown(), (true, 0), "6: marked");
        agent.show(0);
        rows.push(("6. seen", agent.shown(), (false, 0)));
        agent.show(1);
        agent.settle();
        agent.shown();
        agent.show(0);
        agent.show(1);
        rows.push((
            "6. seen, then polls and tab switches",
            agent.shown(),
            (false, 0),
        ));
        agent.finish();
        rows.push(("6. it finishes again", agent.shown(), (true, 0)));

        let mut agent = Agent::new(cx);
        agent.feed([Agent::snapshot("a", "hello")]);
        agent.finish();
        agent.feed(
            ["compaction_start", "compaction_end"]
                .map(|kind| pi_rpc::Incoming::Event(json!({"type": kind}))),
        );
        agent.feed([Agent::snapshot("a", "summary")]);
        rows.push(("7. compacted", agent.shown(), (true, 0)));
        agent.settle();
        rows.push(("7. renamed", agent.shown(), (true, 0)));

        let wrong: Vec<_> = rows
            .into_iter()
            .filter(|(_, is, want)| is != want)
            .collect();
        reached.retain(|(_, reach)| *reach != crate::features::notices::Reach::Open);
        assert_eq!(
            (wrong, reached),
            (vec![], vec![]),
            "(what, is, should be) marked, conversation; notices of A that don't open"
        );
    }

    /// Issue #586: a run that ends in a background tab leaves the "done,
    /// unseen" mark on its tab and its workspace; focusing the tab clears it.
    #[gpui::test]
    fn a_run_ending_unseen_marks_the_tab_until_focus(cx: &mut TestAppContext) {
        if isolated(
            "features::workspace::view::tests::a_run_ending_unseen_marks_the_tab_until_focus",
        ) {
            return;
        }
        let (workspace, mut cx) = workspace_window(cx);
        let (agent, session) = cx.update(|window, cx| {
            cx.set_global(crate::features::session::InertTestBackend(
                Default::default(),
            ));
            cx.set_global(PaneFactories {
                terminal: Some(Rc::new(|_, _, cx| PaneItem {
                    kind: PaneKind::Terminal,
                    view: cx.new(|_| Invisible).into(),
                    focus: cx.focus_handle(),
                    title: Rc::new(|_| "Terminal".into()),
                    unsaved: None,
                })),
                ..Default::default()
            });
            workspace.update(cx, |ws, cx| {
                let root = ws.root();
                ws.open_tab(PaneKind::Agent, root.clone(), None, None, window, cx);
                let agent = ws.focused_pane().unwrap();
                let session = ws.active_session().unwrap();
                // A terminal tab shows over the agent's: its pane is unseen.
                ws.open_tab(PaneKind::Terminal, root, None, None, window, cx);
                (agent, session)
            })
        });
        cx.run_until_parked();

        // The agent was running; its run ends while the terminal tab shows.
        feed(&session, [started()], &mut cx);
        workspace.read_with(&cx, |ws, _| assert!(ws.panes[&agent].running));
        feed(&session, [settled(false)], &mut cx);
        cx.run_until_parked();
        workspace.read_with(&cx, |ws, cx| {
            assert!(ws.panes[&agent].done_unseen, "the run ended unseen");
            assert_eq!(ws.space_activity(&ws.spaces[0], cx).done, 1);
            let tabs = ws.sidebar_tabs(0, cx);
            let entry = tabs.iter().find(|t| t.pane == Some(agent)).unwrap();
            assert!(entry.done_unseen, "the tab carries the mark");
        });

        // Focusing the agent's tab draws it: the mark clears.
        cx.update(|window, cx| {
            window.activate_window();
            workspace.update(cx, |ws, cx| ws.activate(0, window, cx));
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        workspace.read_with(&cx, |ws, cx| {
            assert!(!ws.panes[&agent].done_unseen, "seen: the mark goes");
            assert_eq!(ws.space_activity(&ws.spaces[0], cx).done, 0);
        });
    }

    /// Issue #586: a run that ends in the focused pane of the active window
    /// leaves no mark once the window draws.
    #[gpui::test]
    fn a_run_ending_in_the_shown_pane_leaves_no_dot(cx: &mut TestAppContext) {
        if isolated(
            "features::workspace::view::tests::a_run_ending_in_the_shown_pane_leaves_no_dot",
        ) {
            return;
        }
        let (workspace, mut cx) = workspace_window(cx);
        let (agent, session) = cx.update(|window, cx| {
            cx.set_global(crate::features::session::InertTestBackend(
                Default::default(),
            ));
            workspace.update(cx, |ws, cx| {
                let root = ws.root();
                ws.open_tab(PaneKind::Agent, root, None, None, window, cx);
                (ws.focused_pane().unwrap(), ws.active_session().unwrap())
            })
        });
        cx.run_until_parked();

        // The shown agent was running; its run ends while it is on screen.
        feed(&session, [started()], &mut cx);
        workspace.read_with(&cx, |ws, _| assert!(ws.panes[&agent].running));
        feed(&session, [settled(false)], &mut cx);
        cx.run_until_parked();
        cx.update(|window, _| {
            window.activate_window();
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        workspace.read_with(&cx, |ws, cx| {
            assert!(!ws.panes[&agent].done_unseen, "the pane was seen");
            assert_eq!(ws.space_activity(&ws.spaces[0], cx).done, 0);
        });
    }

    /// Issue #586: a background run that starts and settles inside one
    /// backend batch never shows `running` to the window, yet it ended
    /// unseen all the same.
    #[gpui::test]
    fn a_run_starting_and_ending_in_one_batch_marks_the_tab(cx: &mut TestAppContext) {
        if isolated(
            "features::workspace::view::tests::a_run_starting_and_ending_in_one_batch_marks_the_tab",
        ) {
            return;
        }
        let (workspace, mut cx) = workspace_window(cx);
        let (agent, session) = cx.update(|window, cx| {
            cx.set_global(crate::features::session::InertTestBackend(
                Default::default(),
            ));
            cx.set_global(PaneFactories {
                terminal: Some(Rc::new(|_, _, cx| PaneItem {
                    kind: PaneKind::Terminal,
                    view: cx.new(|_| Invisible).into(),
                    focus: cx.focus_handle(),
                    title: Rc::new(|_| "Terminal".into()),
                    unsaved: None,
                })),
                ..Default::default()
            });
            workspace.update(cx, |ws, cx| {
                let root = ws.root();
                ws.open_tab(PaneKind::Agent, root.clone(), None, None, window, cx);
                let agent = ws.focused_pane().unwrap();
                let session = ws.active_session().unwrap();
                ws.open_tab(PaneKind::Terminal, root, None, None, window, cx);
                (agent, session)
            })
        });
        cx.run_until_parked();

        cx.update(|window, cx| {
            session.update(cx, |view, cx| {
                view.handle_batch(
                    [
                        serde_json::json!({ "type": "agent_start" }),
                        serde_json::json!({ "type": "agent_settled" }),
                    ]
                    .map(pi_rpc::Incoming::Event),
                    window,
                    cx,
                )
            })
        });
        cx.run_until_parked();
        workspace.read_with(&cx, |ws, _| {
            assert!(!ws.panes[&agent].running);
            assert!(
                ws.panes[&agent].done_unseen,
                "a run that started and ended in one batch still ended unseen"
            );
        });
    }

    /// Issue #586 (review): a run that starts and settles in one batch while
    /// its pane shows changes no other chrome field; the window still hears
    /// of it, so switching tabs before the title poll leaves no mark.
    #[gpui::test]
    fn a_one_batch_run_seen_on_screen_stays_seen_after_switching(cx: &mut TestAppContext) {
        if isolated(
            "features::workspace::view::tests::a_one_batch_run_seen_on_screen_stays_seen_after_switching",
        ) {
            return;
        }
        let (workspace, mut cx) = workspace_window(cx);
        let (agent, session) = cx.update(|window, cx| {
            cx.set_global(crate::features::session::InertTestBackend(
                Default::default(),
            ));
            cx.set_global(PaneFactories {
                terminal: Some(Rc::new(|_, _, cx| PaneItem {
                    kind: PaneKind::Terminal,
                    view: cx.new(|_| Invisible).into(),
                    focus: cx.focus_handle(),
                    title: Rc::new(|_| "Terminal".into()),
                    unsaved: None,
                })),
                ..Default::default()
            });
            workspace.update(cx, |ws, cx| {
                let root = ws.root();
                ws.open_tab(PaneKind::Agent, root, None, None, window, cx);
                (ws.focused_pane().unwrap(), ws.active_session().unwrap())
            })
        });
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();

        // Two runs on screen, each inside one batch: the second changes
        // nothing but the count of ended runs.
        for _ in 0..2 {
            cx.update(|window, cx| {
                session.update(cx, |view, cx| {
                    view.handle_batch(
                        [
                            serde_json::json!({ "type": "agent_start" }),
                            serde_json::json!({ "type": "agent_settled" }),
                        ]
                        .map(pi_rpc::Incoming::Event),
                        window,
                        cx,
                    )
                })
            });
            cx.run_until_parked();
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
        }
        workspace.read_with(&cx, |ws, _| {
            assert!(!ws.panes[&agent].done_unseen, "the runs were seen");
        });

        // Another tab shows before the title poll; the poll then finds
        // nothing new.
        cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                let root = ws.root();
                ws.open_tab(PaneKind::Terminal, root, None, None, window, cx);
            })
        });
        cx.run_until_parked();
        workspace.update(&mut cx, |ws, cx| ws.refresh_titles(cx));
        workspace.read_with(&cx, |ws, _| {
            assert!(
                !ws.panes[&agent].done_unseen,
                "a completion seen on screen is not marked unseen later"
            );
        });
    }

    /// Issue #586 (review): drawing a pane sees every run it ended, so a
    /// count the pane had not read yet doesn't come back as a mark.
    #[gpui::test]
    fn seeing_a_pane_consumes_its_ended_runs(cx: &mut TestAppContext) {
        if isolated("features::workspace::view::tests::seeing_a_pane_consumes_its_ended_runs") {
            return;
        }
        let (workspace, mut cx) = workspace_window(cx);
        let (agent, session) = cx.update(|window, cx| {
            cx.set_global(crate::features::session::InertTestBackend(
                Default::default(),
            ));
            cx.set_global(PaneFactories {
                terminal: Some(Rc::new(|_, _, cx| PaneItem {
                    kind: PaneKind::Terminal,
                    view: cx.new(|_| Invisible).into(),
                    focus: cx.focus_handle(),
                    title: Rc::new(|_| "Terminal".into()),
                    unsaved: None,
                })),
                ..Default::default()
            });
            workspace.update(cx, |ws, cx| {
                let root = ws.root();
                ws.open_tab(PaneKind::Agent, root, None, None, window, cx);
                (ws.focused_pane().unwrap(), ws.active_session().unwrap())
            })
        });
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
        cx.update(|window, cx| {
            session.update(cx, |view, cx| {
                view.handle_batch(
                    [
                        serde_json::json!({ "type": "agent_start" }),
                        serde_json::json!({ "type": "agent_settled" }),
                    ]
                    .map(pi_rpc::Incoming::Event),
                    window,
                    cx,
                )
            })
        });
        cx.run_until_parked();
        // The pane has not read the ended run yet when the window draws it.
        workspace.update(&mut cx, |ws, _| {
            ws.panes.get_mut(&agent).unwrap().seen_run = 0
        });
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });

        cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                let root = ws.root();
                ws.open_tab(PaneKind::Terminal, root, None, None, window, cx);
            })
        });
        cx.run_until_parked();
        workspace.update(&mut cx, |ws, cx| ws.refresh_titles(cx));
        workspace.read_with(&cx, |ws, _| {
            assert!(
                !ws.panes[&agent].done_unseen,
                "the drawn pane's ended run was seen"
            );
        });
    }

    /// Issue #586: a run that ends while the Agents screen covers its pane
    /// stays marked; closing the screen shows the pane and clears it.
    #[gpui::test]
    fn a_run_ending_under_the_agents_screen_keeps_its_mark(cx: &mut TestAppContext) {
        if isolated(
            "features::workspace::view::tests::a_run_ending_under_the_agents_screen_keeps_its_mark",
        ) {
            return;
        }
        let (workspace, mut cx) = workspace_window(cx);
        let (agent, session) = cx.update(|window, cx| {
            cx.set_global(crate::features::session::InertTestBackend(
                Default::default(),
            ));
            workspace.update(cx, |ws, cx| {
                let root = ws.root();
                ws.open_tab(PaneKind::Agent, root, None, None, window, cx);
                (ws.focused_pane().unwrap(), ws.active_session().unwrap())
            })
        });
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();

        // The Agents screen covers the shown agent while its run ends.
        cx.update(|_, cx| {
            session.update(cx, |view, cx| {
                view.open_agents_panel(crate::features::session::AgentsTab::default(), cx)
            })
        });
        feed(&session, [started()], &mut cx);
        workspace.read_with(&cx, |ws, _| assert!(ws.panes[&agent].running));
        feed(&session, [settled(false)], &mut cx);
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        workspace.read_with(&cx, |ws, _| {
            assert!(
                ws.panes[&agent].done_unseen,
                "the pane was under the Agents screen: not seen"
            );
        });

        // Closing the screen shows the pane: the mark goes.
        cx.update(|_, cx| session.update(cx, |view, cx| view.close_agents_panel(cx)));
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        workspace.read_with(&cx, |ws, _| {
            assert!(!ws.panes[&agent].done_unseen, "seen once uncovered");
        });
    }

    /// A workspace counts each pane once, by its first state: an agent that
    /// needs you isn't also working or finished, a working one isn't also
    /// finished (issue #586 keeps the `needs_you`/`working` rule).
    #[gpui::test]
    fn workspace_activity_counts_each_pane_by_its_first_state(cx: &mut TestAppContext) {
        let (workspace, mut cx) = workspace_window(cx);
        cx.run_until_parked();
        workspace.update(&mut cx, |ws, cx| {
            for (id, (needs_you, running, done_unseen)) in [
                (true, true, true),
                (false, true, true),
                (false, false, true),
                (false, false, false),
            ]
            .into_iter()
            .enumerate()
            {
                let id = id + 1;
                ws.panes.insert(
                    id,
                    Pane {
                        item: PaneItem {
                            kind: PaneKind::Terminal,
                            view: cx.new(|_| Invisible).into(),
                            focus: cx.focus_handle(),
                            title: Rc::new(|_| "Pane".into()),
                            unsaved: None,
                        },
                        session: None,
                        cwd: std::env::temp_dir(),
                        path: None,
                        session_file: None,
                        conversation: 0,
                        title: "Pane".into(),
                        running,
                        needs_you,
                        asked: needs_you,
                        done_unseen,
                        seen_run: 0,
                        todo: None,
                        _subscriptions: Vec::new(),
                    },
                );
                ws.spaces[0].tabs.push(Tab {
                    id,
                    pinned: false,
                    state: TabState::Built {
                        tree: PaneTree::Leaf(id),
                        focused: id,
                        zoomed: false,
                    },
                });
            }
            let activity = ws.space_activity(&ws.spaces[0], cx);
            assert_eq!(activity.needs_you, 1);
            assert_eq!(activity.working, 1);
            assert_eq!(activity.done, 1);
        });
    }

    #[cfg(unix)]
    #[gpui::test]
    fn review_changes_opens_from_the_composer_during_a_turn(cx: &mut TestAppContext) {
        use crate::features::git::{self, Folder};
        use crate::features::session::InertTestBackend;
        use gpui_kit::{Modifiers, VisualTestContext, px, size};
        use std::time::{Duration, Instant};

        if isolated(
            "features::workspace::view::tests::review_changes_opens_from_the_composer_during_a_turn",
        ) {
            return;
        }
        // The isolated workspace's PATH contains only fixtures. Supply Git
        // without enabling login profiles or exposing other launchers.
        std::os::unix::fs::symlink("/usr/bin/git", std::env::temp_dir().join("git")).unwrap();
        let repo = crate::TestDir::new();
        let root = Folder::here(dunce::canonicalize(&repo.0).unwrap());
        let git = |args: &[&str]| {
            let mut command = vec!["-c", "core.hooksPath=.git/hooks"];
            command.extend_from_slice(args);
            git::run(&root, &command).unwrap()
        };
        git(&["init", "-q", "-b", "main", "--template="]);
        for path in ["a.rs", "b.rs", "c.rs"] {
            std::fs::write(root.join(path), "fn before() {}\n").unwrap();
        }
        git(&["add", "--", "a.rs", "b.rs", "c.rs"]);
        git(&[
            "-c",
            "user.name=Review test",
            "-c",
            "user.email=test@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-qm",
            "Initial files",
        ]);

        let script = r#"
for path in a.rs b.rs c.rs; do printf 'fn after() {}\n' > "$path"; done
printf '%s\n' '{"type":"agent_start"}' \
    '{"type":"tool_execution_start","toolCallId":"edit","toolName":"write","args":{"path":"a.rs"}}' \
    '{"type":"tool_execution_end","toolCallId":"edit"}'
exec /bin/cat >/dev/null
"#;
        let spec = pi_rpc::LaunchSpec {
            program: "/bin/sh".into(),
            args: vec!["-c".into(), script.into()],
            cwd: root.to_path_buf(),
            env: Vec::new(),
            launcher: "/bin/sh".into(),
            bundled: None,
        };
        cx.executor().allow_parking();
        let (workspace, mut cx) = workspace_window(cx);
        cx.simulate_resize(size(px(1200.), px(800.)));
        let session = cx.update(|window, cx| {
            cx.set_reduce_motion(true);
            cx.set_global(InertTestBackend(Default::default()));
            window.activate_window();
            workspace.update(cx, |ws, cx| {
                ws.open_tab(PaneKind::Agent, root.to_path_buf(), None, None, window, cx);
                assert!(ws.overlay.is_none());
                ws.active_session().expect("local agent tab")
            })
        });
        session.update_in(&mut cx, |view, window, cx| {
            view.start_stand_in(&spec, window, cx)
        });
        let draw = |cx: &mut VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, cx| {
                _ = window.draw(cx);
            });
        };
        // The stand-in's JSONL and resulting Git read arrive asynchronously.
        let deadline = Instant::now() + Duration::from_secs(10);
        let at = loop {
            draw(&mut cx);
            if let Some(chip) = cx.debug_bounds("review-changes") {
                break chip.center();
            }
            assert!(
                Instant::now() < deadline,
                "dirty repository's Review changes chip did not appear"
            );
            std::thread::sleep(Duration::from_millis(5));
        };
        assert!(session.read_with(&cx, |view, _| view.is_running()));
        cx.simulate_click(at, Modifiers::none());
        draw(&mut cx);
        let review = workspace.read_with(&cx, |ws, _| match &ws.overlay {
            Some((super::super::Overlay::Review(view), _)) => view.clone(),
            _ => panic!("the composer click should open the review overlay"),
        });
        let shown = |cx: &VisualTestContext, path: &str| {
            review.read_with(cx, |review, _| {
                assert_eq!(review.shown_diff(), Some(root.join(path).as_path()));
            });
        };
        shown(&cx, "a.rs");
        let c = cx.debug_bounds("change-Unstaged-c.rs").expect("c.rs row");
        cx.simulate_click(c.center(), Modifiers::none());
        draw(&mut cx);
        shown(&cx, "c.rs");

        let a = cx.debug_bounds("change-Unstaged-a.rs").expect("a.rs row");
        cx.simulate_mouse_move(a.center(), None, Modifiers::none());
        draw(&mut cx);
        assert!(cx.debug_bounds("change-Unstaged-a.rs-actions").is_some());
        assert!(cx.debug_bounds("change-Unstaged-b.rs-actions").is_none());

        // A refresh moves another row under the motionless pointer and
        // changes the count, but must keep the selected file's diff.
        git(&["add", "--", "a.rs"]);
        std::fs::write(root.join("d.rs"), "fn added() {}\n").unwrap();
        cx.executor().advance_clock(Duration::from_secs(3));
        draw(&mut cx);
        draw(&mut cx);
        assert!(cx.debug_bounds("change-Staged-a.rs").is_some());
        assert!(cx.debug_bounds("change-Untracked-d.rs").is_some());
        assert!(cx.debug_bounds("change-Unstaged-b.rs-actions").is_some());
        shown(&cx, "c.rs");

        let b = cx.debug_bounds("change-Unstaged-b.rs").expect("b.rs row");
        cx.simulate_click(b.center(), Modifiers::none());
        draw(&mut cx);
        shown(&cx, "b.rs");
        assert!(session.read_with(&cx, |view, _| view.is_running()));
        assert!(session.read_with(&cx, |view, _| view.shutdown_backend()));
    }

    /// The workspace's own root focus handle keeps the window-level
    /// shortcuts (⌘T / ⌘⇧T / ⌘O) reachable when there is no pane to own the
    /// keyboard. Before the fix, an empty workspace renders only a button and
    /// a message, nothing registers a focusable element, and the window has
    /// no focused element, so the dispatch path starts at the actionless
    /// root and none of those bindings reaches the workspace's listeners.
    #[gpui::test]
    fn empty_workspace_shortcuts_reach_the_root_focus_handle(cx: &mut TestAppContext) {
        let (workspace, mut cx) = workspace_window(cx);
        cx.run_until_parked();
        // Draw the empty workspace A so the rendered dispatch tree is current.
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });

        // The first frame of an empty workspace leaves the root handle holding
        // the keyboard: a workspace restored with no tabs never passes through
        // `activate`, so without that frame-level focus the window has nothing
        // focused and the leader's choices are dispatched into an empty path.
        let focus = workspace.read_with(&cx, |workspace, _| workspace.focus.clone());
        cx.update(|window, _| assert!(focus.is_focused(window)));

        // Drop focus and switch in one update. Leaving between the two flushes
        // effects and renders a frame, and `render` focuses the root handle
        // whenever the window has none: the blur would be undone before the
        // switch, and the assertion would hold on that leftover focus instead
        // of on the one the switch is supposed to restore.
        cx.update(|window, cx| {
            window.blur(cx);
            assert!(!focus.is_focused(window));

            // Switch to the empty workspace B through the real entry path: no
            // manual `focus_active` call, exactly what the app does.
            workspace.update(cx, |workspace, cx| {
                workspace.switch_workspace(1, window, cx)
            });
            assert!(focus.is_focused(window));
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });

        // The switch focused the root handle, so each of the three reported
        // shortcuts resolves to the workspace's action listeners.
        cx.update(|window, cx| {
            let focus = workspace.read(cx).focus.clone();
            assert!(focus.is_focused(window));
            assert!(window.is_action_available_in(&super::super::NewTab, &focus, cx));
            assert!(window.is_action_available_in(&super::super::NewTerminalTab, &focus, cx));
            assert!(window.is_action_available_in(&super::super::OpenExplorer, &focus, cx));
        });

        // Make a tab available and open the actual title-bar dropdown.
        cx.update(|_, cx| {
            workspace.update(cx, |workspace, cx| {
                use super::super::{Tab, TabState};
                use crate::features::workspaces::{SavedPane, SavedTab};
                use crate::shared::pane::{PaneKind, PaneTree};
                workspace.spaces[1].tabs.push(Tab {
                    id: 1,
                    pinned: false,
                    state: TabState::Unbuilt(SavedTab {
                        stamps: Default::default(),
                        layout: PaneTree::Leaf(SavedPane {
                            kind: PaneKind::Terminal,
                            cwd: std::env::temp_dir(),
                            path: None,
                            session: None,
                            title: None,
                            served: None,
                            agent: None,
                        }),
                        pinned: false,
                        focused: 0,
                    }),
                });
                cx.notify();
            });
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        let at = cx
            .debug_bounds("title-layout-trigger")
            .expect("layout button")
            .center();
        cx.simulate_click(at, gpui_kit::Modifiers::none());
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        for label in [
            "New pane, tiled",
            "Split right",
            "Split down",
            "layout-close",
        ] {
            assert!(
                cx.debug_bounds(label).is_some(),
                "missing menu entry: {label}"
            );
        }
        let missing: Vec<_> = ["Split with agent", "Split with terminal"]
            .into_iter()
            .filter(|label| cx.debug_bounds(label).is_none())
            .collect();
        assert!(missing.is_empty(), "missing menu entries: {missing:?}");
    }

    // Each interaction runs in its own process: SessionView reads its homes and
    // starts a launcher, neither of which may point at the user's installation.
    pub(crate) fn isolated(name: &str) -> bool {
        isolated_with_shell(name, false)
    }

    pub(crate) fn isolated_with_shell(name: &str, interactive: bool) -> bool {
        const MARKER: &str = "GPUI_LAYOUT_MENU_TEST_CHILD";
        if std::env::var(MARKER).ok().as_deref() == Some(name) {
            return false;
        }
        let scratch = crate::TestDir::new();
        let root = &scratch.0;
        let launcher = root.join(if cfg!(windows) {
            "launcher.cmd"
        } else {
            "launcher"
        });
        std::fs::write(
            &launcher,
            if cfg!(windows) {
                "@exit /b 0\r\n"
            } else {
                "#!/bin/sh\nexit 0\n"
            },
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&launcher, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        let mut command = std::process::Command::new(std::env::current_exe().unwrap());
        let mut shell = launcher.clone();
        if interactive {
            // No personal profiles; all executable fixtures belong to this temp root.
            // Name the final binary for ShellIdle's process-identity check.
            shell = root.join("bash");
            std::fs::write(&shell, "#!/bin/sh\nunset ENV BASH_ENV\nexport INPUTRC=/dev/null HISTFILE=/dev/null\nexec /bin/bash --noprofile --norc -i\n").unwrap();
            std::fs::set_permissions(&shell, std::fs::metadata(&launcher).unwrap().permissions())
                .unwrap();
        }
        command.arg(name).arg("--exact").arg("--nocapture");
        for key in [
            "HOME",
            "USERPROFILE",
            "APPDATA",
            "LOCALAPPDATA",
            "GENTLE_SHELL_GPUI_DATA_DIR",
            "GENTLE_SHELL_HOME",
            "PI_CODING_AGENT_DIR",
            "GENTLE_PI_CONFIG_HOME",
            "GENTLE_SHELL_USER_PI_HOME",
            "XDG_CONFIG_HOME",
            "XDG_CACHE_HOME",
            "XDG_DATA_HOME",
        ] {
            command.env(key, root.join(key));
        }
        command
            .env("GENTLE_SHELL_CONFIG", root.join("config.json"))
            .env("GENTLE_SHELL_BIN", &launcher)
            .env("SHELL", &shell)
            .env("PATH", root)
            .env("TEMP", root)
            .env("TMP", root)
            .env("TMPDIR", root)
            .env("GENTLE_SHELL_ARGS", "")
            .env(MARKER, name)
            .current_dir(root);
        let status = command.status().expect("run isolated menu test");
        assert!(status.success(), "isolated menu test failed: {status}");
        true
    }

    /// The shown tab is restored while the window is still being built: the
    /// notice of a folder that's gone must wait for the window's root, or the
    /// app closes at every launch (#1476).
    #[gpui::test]
    fn a_launch_restores_a_terminal_whose_folder_is_gone(cx: &mut TestAppContext) {
        use crate::features::workspaces::{SavedPane, SavedState, SavedTab, SavedWorkspace, save};
        use gpui_kit::component::WindowExt as _;

        if isolated(
            "features::workspace::view::tests::a_launch_restores_a_terminal_whose_folder_is_gone",
        ) {
            return;
        }
        let root = std::env::temp_dir();
        crate::features::setup::mark_done();
        save(&SavedState {
            workspaces: vec![SavedWorkspace {
                name: "shop".into(),
                root: root.clone(),
                tabs: vec![SavedTab {
                    layout: PaneTree::Leaf(SavedPane {
                        kind: PaneKind::Terminal,
                        cwd: root.join("deleted"),
                        path: None,
                        session: None,
                        agent: None,
                        title: None,
                        served: None,
                    }),
                    pinned: false,
                    focused: 0,
                    stamps: Default::default(),
                }],
                active_tab: 0,
                last_active: 0,
                badge: Default::default(),
                sidebar_expanded: true,
                project_group: None,
            }],
            ..Default::default()
        })
        .unwrap();
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::shared::themes::init(cx);
            crate::shared::backdrop::init(cx);
            crate::features::browser::init(cx);
            crate::features::app_update::init(cx);
            crate::features::hydration::init(cx);
            cx.set_global(PaneFactories {
                terminal: Some(Rc::new(|_, _, cx| PaneItem {
                    kind: PaneKind::Terminal,
                    view: cx.new(|_| Invisible).into(),
                    focus: cx.focus_handle(),
                    title: Rc::new(|_| "Terminal".into()),
                    unsaved: None,
                })),
                ..Default::default()
            });
        });
        // Opened with its folder: a plain launch shows the Command center.
        let opening = cx.update(|cx| {
            gpui_kit::open_window(WindowOptions::default(), cx, |window, cx| {
                cx.new(|cx| Workspace::new(Some(root), None, None, window, cx))
            })
        });
        let (handle, workspace) = cx.foreground_executor().block_test(opening).unwrap();
        cx.update(|cx| {
            handle.update(cx, |_, window, cx| {
                assert_eq!(workspace.read(cx).panes.len(), 1);
                assert_eq!(window.notifications(cx).len(), 1);
            })
        })
        .unwrap();
    }

    #[cfg(unix)]
    #[gpui::test]
    fn floating_terminal_retries_a_failed_shell(cx: &mut TestAppContext) {
        use std::os::unix::fs::PermissionsExt;
        if isolated_with_shell(
            "features::workspace::view::tests::floating_terminal_retries_a_failed_shell",
            true,
        ) {
            return;
        }
        let shell = std::env::temp_dir().join("bash"); // fixture, never the user's shell
        let permissions = std::fs::metadata(&shell).unwrap().permissions();
        std::fs::set_permissions(&shell, std::fs::Permissions::from_mode(0o600)).unwrap();
        cx.executor().allow_parking();
        let (ws, mut cx) = workspace_window(cx);
        cx.update(|window, cx| {
            crate::app::bind_keys(cx);
            ws.update(cx, |ws, cx| ws.focus_active(window, cx));
            let _ = window.draw(cx);
        });
        let toggle = |cx: &mut gpui_kit::VisualTestContext| {
            cx.simulate_keystrokes("ctrl-`");
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
        };
        toggle(&mut cx);
        assert!(cx.debug_bounds("terminal-spawn-error").is_some());
        std::fs::set_permissions(&shell, permissions).unwrap();
        toggle(&mut cx);
        assert!(cx.debug_bounds("floating-terminal").is_none());
        toggle(&mut cx);
        assert!(cx.debug_bounds("floating-terminal").is_some());
        assert!(
            cx.debug_bounds("terminal-spawn-error").is_none(),
            "reopened the failed view"
        );
        cx.simulate_input("printf ready > \"$TMPDIR/retried-shell\"");
        cx.simulate_keystrokes("enter");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while std::fs::read_to_string(std::env::temp_dir().join("retried-shell"))
            .as_deref()
            .ok()
            != Some("ready")
        {
            assert!(
                std::time::Instant::now() < deadline,
                "retry did not run the command"
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    #[cfg(unix)]
    #[gpui::test]
    fn floating_terminal_keeps_the_shell_and_underlying_screen(cx: &mut TestAppContext) {
        if isolated_with_shell(
            "features::workspace::view::tests::floating_terminal_keeps_the_shell_and_underlying_screen",
            true,
        ) {
            return;
        }
        cx.executor().allow_parking();
        let (ws, mut cx) = workspace_window(cx);
        cx.update(|window, cx| {
            crate::app::bind_keys(cx);
            ws.update(cx, |ws, cx| ws.open_docs(window, cx));
            let _ = window.draw(cx);
        });
        let origin = cx.update(|window, cx| window.focused(cx).unwrap());
        assert!(cx.debug_bounds("floating-terminal").is_none());
        cx.simulate_keystrokes("ctrl-`");
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert!(
            cx.debug_bounds("floating-terminal").is_some(),
            "toggle opens the PTY"
        );
        let shell_focus = cx.update(|window, cx| window.focused(cx).unwrap());
        assert_ne!(shell_focus, origin);
        // Escape belongs to the shell. Submit that line separately so its
        // escape byte cannot prefix the next shell command.
        cx.simulate_keystrokes("escape enter");
        cx.simulate_input("cd / && printf ");
        cx.simulate_keystrokes("ctrl-`");
        cx.update(|window, cx| {
            let _ = window.draw(cx);
            assert!(origin.is_focused(window));
            assert!(matches!(
                ws.read(cx).overlay,
                Some((super::super::Overlay::Docs(_), _))
            ));
        });
        assert!(cx.debug_bounds("floating-terminal").is_none());
        cx.simulate_keystrokes("ctrl-`");
        cx.update(|window, cx| {
            let _ = window.draw(cx);
            assert!(
                shell_focus.is_focused(window),
                "same terminal, not a second view"
            );
        });
        let marker = std::env::temp_dir().join("floating-result");
        cx.simulate_input(&format!("'%s' \"$PWD\" > '{}'", marker.display()));
        cx.simulate_keystrokes("enter");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while std::fs::read_to_string(&marker).as_deref().ok() != Some("/") {
            assert!(
                std::time::Instant::now() < deadline,
                "shell did not complete the retained input"
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        cx.simulate_input("exit");
        cx.simulate_keystrokes("enter");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while cx.debug_bounds("floating-terminal").is_some() {
            assert!(
                std::time::Instant::now() < deadline,
                "shell exit did not dismiss the view"
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
            cx.run_until_parked();
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
        }
        cx.update(|window, cx| {
            assert!(origin.is_focused(window));
            assert_eq!(ws.read(cx).spaces.len(), 2);
            assert!(ws.read(cx).spaces.iter().all(|space| space.tabs.is_empty()));
        });
    }

    #[cfg(unix)]
    #[gpui::test]
    fn floating_terminal_gsd_lookup_in_local_shells(cx: &mut TestAppContext) {
        if isolated_with_shell(
            "features::workspace::view::tests::floating_terminal_gsd_lookup_in_local_shells",
            true,
        ) {
            return;
        }
        crate::platform::shims::install();
        cx.executor().allow_parking();
        let (ws, mut cx) = workspace_window(cx);
        let root = std::env::temp_dir();
        cx.update(|window, cx| {
            crate::app::integration::register(cx);
            crate::app::bind_keys(cx);
            ws.update(cx, |ws, cx| {
                ws.open_tab(PaneKind::Terminal, root.clone(), None, None, window, cx);
            });
            let _ = window.draw(cx);
        });
        let data =
            std::path::PathBuf::from(std::env::var_os("GENTLE_SHELL_GPUI_DATA_DIR").unwrap());
        assert!(!data.join("toolchain/bin/gsd").exists());
        for (marker, expected) in [
            ("ordinary", data.join("terminal/bin/gsd")),
            ("floating", root.join("gsd")),
        ] {
            if marker == "floating" {
                std::fs::copy(root.join("launcher"), &expected).unwrap();
                cx.simulate_keystrokes("ctrl-`");
                cx.update(|window, cx| {
                    let _ = window.draw(cx);
                });
                assert!(cx.debug_bounds("floating-terminal").is_some());
            }
            cx.simulate_input(&format!("command -v gsd > \"$TMPDIR/{marker}\""));
            cx.simulate_keystrokes("enter");
            wait_for_shell_output(marker, &format!("{}\n", expected.display()));
            if marker == "ordinary" {
                let bin = root.join("user-bin");
                std::fs::create_dir(&bin).unwrap();
                let foreign = bin.join("gsd");
                std::fs::write(
                    &foreign,
                    "#!/bin/sh\nprintf '%s\\n' \"$@\" > \"$TMPDIR/foreign-args\"\n",
                )
                .unwrap();
                std::fs::set_permissions(
                    &foreign,
                    std::fs::metadata(&expected).unwrap().permissions(),
                )
                .unwrap();
                std::fs::write(
                    root.join("profile"),
                    "export PATH=\"$PATH:$TMPDIR/user-bin\"\n",
                )
                .unwrap();
                cx.simulate_input(". \"$TMPDIR/profile\"; hash -r; gsd t; printf '%s' \"$?\" > \"$TMPDIR/gsd-status\"");
                cx.simulate_keystrokes("enter");
                wait_for_shell_output("gsd-status", "0");
                assert_eq!(
                    std::fs::read_to_string(root.join("foreign-args")).unwrap(),
                    "t\n"
                );
                cx.run_until_parked();
                ws.read_with(&cx, |ws, _| {
                    assert_eq!(
                        ws.spaces
                            .iter()
                            .map(|space| space.tabs.len())
                            .sum::<usize>(),
                        1
                    );
                });
            }
        }
    }

    #[cfg(unix)]
    fn wait_for_shell_output(marker: &str, expected: &str) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            let actual = std::fs::read_to_string(std::env::temp_dir().join(marker));
            if actual.as_deref().ok() == Some(expected) {
                return;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "{marker}: expected {expected:?}, got {actual:?}"
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    #[cfg(unix)]
    #[gpui::test]
    fn floating_terminal_preserves_backend_panes_and_protects_hidden_jobs(cx: &mut TestAppContext) {
        if isolated_with_shell(
            "features::workspace::view::tests::floating_terminal_preserves_backend_panes_and_protects_hidden_jobs",
            true,
        ) {
            return;
        }
        // A harmless local stand-in for a workspace backend; no remote process.
        crate::features::backend::save(&gentle_core::backend::Backend::Command {
            prefix: vec![
                "/bin/sh".into(),
                "-c".into(),
                "printf %s \"$PATH\" > \"$TMPDIR/pane-backend\"".into(),
            ],
        })
        .unwrap();
        cx.executor().allow_parking();
        let (ws, mut cx) = workspace_window(cx);
        let _pane = cx.update(|window, cx| {
            crate::app::bind_keys(cx);
            let pane = cx.new(|cx| {
                crate::features::terminal::TerminalView::new(std::env::temp_dir(), window, cx)
            });
            ws.update(cx, |ws, cx| {
                assert!(ws.may_close(window, cx));
                ws.focus_active(window, cx);
            });
            let _ = window.draw(cx);
            pane
        });
        cx.simulate_keystrokes("ctrl-`");
        cx.update(|window, cx| {
            let _ = window.draw(cx);
            let focus = window.focused(cx).unwrap();
            ws.update(cx, |ws, cx| {
                ws.leader_key(
                    &gpui_kit::Keystroke::parse("ctrl-space").unwrap(),
                    window,
                    cx,
                );
                assert!(
                    focus.is_focused(window),
                    "leader must not take focus from the floating PTY"
                );
            });
        });
        cx.simulate_input("printf %s \"$PATH\" > \"$TMPDIR/shell-ready\"");
        cx.simulate_keystrokes("enter");
        let inherited = std::env::var("PATH").unwrap();
        wait_for_shell_output("pane-backend", &inherited);
        let data = std::env::var("GENTLE_SHELL_GPUI_DATA_DIR").unwrap();
        wait_for_shell_output("shell-ready", &format!("{inherited}:{data}/terminal/bin"));
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                assert!(
                    ws.may_close(window, cx),
                    "an idle floating shell does not warn"
                )
            })
        });
        cx.simulate_input("/bin/sh -c 'printf busy > \"$TMPDIR/job-ready\"; read answer'");
        cx.simulate_keystrokes("enter");
        wait_for_shell_output("job-ready", "busy");
        cx.simulate_keystrokes("ctrl-`");
        cx.update(|window, cx| {
            let _ = window.draw(cx);
            ws.update(cx, |ws, cx| {
                assert!(
                    !ws.may_close(window, cx),
                    "a hidden foreground job must warn"
                )
            });
        });
    }

    /// An agent in a turn it has not told of yet has a message queued that
    /// goes with it: closing its tab or quitting asks first, as in one seen.
    #[cfg(unix)]
    #[gpui::test]
    fn an_agent_in_a_turn_not_seen_yet_is_asked_about(cx: &mut TestAppContext) {
        if isolated_with_shell(
            "features::workspace::view::tests::an_agent_in_a_turn_not_seen_yet_is_asked_about",
            true,
        ) {
            return;
        }
        use crate::features::session::InertTestBackend;
        use std::time::{Duration, Instant};
        let script = r#"while IFS= read -r line; do
  id=${line##*'"id":"'}
  id=${id%%'"'*}
  case "$line" in
    *'"message":"go"'*)
      printf '{"type":"queue_update","steering":["go"],"followUp":[]}\n'
      data='{"disposition":"queued"}' ;;
    *) data='{"isStreaming":true}' ;;
  esac
  printf '{"type":"response","id":"%s","success":true,"data":%s}\n' "$id" "$data"
done"#;
        let spec = pi_rpc::LaunchSpec {
            program: "/bin/sh".into(),
            args: vec!["-c".into(), script.into()],
            cwd: std::env::temp_dir(),
            env: Vec::new(),
            launcher: "/bin/sh".into(),
            bundled: None,
        };
        cx.executor().allow_parking();
        let (ws, mut cx) = workspace_window(cx);
        let session = cx.update(|window, cx| {
            cx.set_global(InertTestBackend(Default::default()));
            ws.update(cx, |ws, cx| {
                let root = std::env::temp_dir();
                ws.open_tab(PaneKind::Agent, root, None, None, window, cx);
                ws.active_session().expect("the agent's tab")
            })
        });
        session.update_in(&mut cx, |view, window, cx| {
            view.start_stand_in(&spec, window, cx);
            assert!(!view.in_turn());
            view.send_message("go", window, cx).unwrap();
        });
        let deadline = Instant::now() + Duration::from_secs(10);
        while !session.read_with(&cx, |view, _| view.in_turn()) {
            assert!(Instant::now() < deadline, "the message was never queued");
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(5));
        }
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                let agent = ws.active_session();
                let pane = ws.panes.iter().find(|(_, pane)| pane.session == agent);
                let pane = *pane.unwrap().0;
                assert!(!ws.panes[&pane].running, "nothing says it works yet");
                assert_eq!(ws.busy_titles([pane], cx).len(), 1);
                assert!(!ws.may_close(window, cx));
            });
        });
        session.update(&mut cx, |view, _| view.shutdown_backend());
    }

    pub(crate) fn settings_capture_window(
        cx: &mut TestAppContext,
    ) -> (
        gpui_kit::Entity<super::super::SettingsView>,
        gpui_kit::VisualTestContext,
    ) {
        // The real PTY reader wakes GPUI from its I/O thread.
        cx.executor().allow_parking();
        let (ws, mut cx) = workspace_window(cx);
        let settings = cx.update(|window, cx| {
            cx.set_global(crate::features::settings::InertSettingsProbes);
            crate::app::bind_keys(cx);
            ws.update(cx, |ws, cx| {
                ws.open_settings(window, cx);
                let Some((super::super::Overlay::Settings(view), _)) = &ws.overlay else {
                    panic!("no settings view")
                };
                view.clone()
            })
        });
        (settings, cx)
    }

    #[cfg(unix)]
    #[gpui::test]
    fn agents_of_two_machines_are_linked_from_their_row(cx: &mut TestAppContext) {
        use gentle_core::remote_machines::{SshAddress, THIS_MACHINE};
        use gpui_kit::{Modifiers, VisualTestContext, px, size};
        use pi_rpc::remote::intercom::{Ask, Link, LinkState, State};
        use pi_rpc::remote::{Connection, Stream};
        use serde_json::json;
        use std::{
            os::unix::net::UnixStream,
            time::{Duration, Instant},
        };

        use crate::features::remote;

        fn relay_pair() -> (Connection, Connection) {
            let (desktop, relay) = UnixStream::pair().unwrap();
            (
                Connection::plain(Stream::Unix(desktop), "desktop".into()).unwrap(),
                Connection::plain(Stream::Unix(relay), "relay".into()).unwrap(),
            )
        }

        /// Answer both servers' asks until `selector` shows.
        fn until(
            cx: &mut VisualTestContext,
            servers: &mut [(Connection, State); 2],
            selector: &'static str,
        ) {
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                for (relay, state) in servers.iter_mut() {
                    let incoming = relay.incoming();
                    while let Ok(message) = incoming.try_recv() {
                        let Ok(ask) = Ask::parse(&message) else {
                            continue;
                        };
                        let link = |state| move |address| Link { address, state };
                        match ask {
                            Ask::Finish { address } => {
                                state.links = vec![link(LinkState::On)(address)]
                            }
                            Ask::Stop { .. } => state.links.clear(),
                            _ => {}
                        }
                        let mut answer = state.message();
                        answer["id"] = message["id"].clone();
                        if message["do"] == "invite" {
                            answer["token"] = json!("gss_x");
                            answer["fingerprint"] = json!("abc");
                        }
                        relay.send(&answer).unwrap();
                    }
                }
                cx.run_until_parked();
                cx.update(|window, cx| {
                    let _ = window.draw(cx);
                });
                if cx.debug_bounds(selector).is_some() {
                    return;
                }
                assert!(Instant::now() < deadline, "no {selector}");
                std::thread::sleep(Duration::from_millis(2));
            }
        }

        let press_space = |cx: &mut VisualTestContext| {
            let keystroke = gpui_kit::Keystroke::parse("space").unwrap();
            cx.simulate_keystrokes("space");
            cx.simulate_event(gpui_kit::KeyUpEvent { keystroke });
        };
        const OFF: &str = "remote-agents:ssh://me@studio:false:";
        const ON: &str = "remote-agents:ssh://me@studio:true:";
        let click = |selector: &'static str, cx: &mut VisualTestContext| {
            // Into view first: the body clips what it scrolls.
            let body = cx.debug_bounds("settings-body").expect("settings body");
            let at = cx.debug_bounds(selector).expect(selector).center();
            if !body.contains(&at) {
                cx.simulate_event(gpui_kit::ScrollEvent {
                    position: body.center(),
                    delta: gpui_kit::ScrollDelta::Pixels(gpui_kit::point(
                        px(0.),
                        body.center().y - at.y,
                    )),
                    ..Default::default()
                });
                cx.update(|window, cx| {
                    let _ = window.draw(cx);
                });
            }
            let at = cx.debug_bounds(selector).expect(selector).center();
            cx.simulate_click(at, Modifiers::none());
        };

        let (settings, mut cx) = settings_capture_window(cx);
        let studio = remote::SavedMachine::over_ssh(&SshAddress::parse("me@studio").unwrap());
        let hello = json!({"type": "hello", "version": 1, "exec": true, "intercom": true});
        let (here, here_relay) = relay_pair();
        let (there, there_relay) = relay_pair();
        let dir = crate::TestDir::new();
        cx.update(|_, cx| {
            remote::load(None, Some(dir.0.join("remote")), false, cx);
            remote::set_this_machine(remote::MachineState::Connecting, cx);
            remote::reconnect(THIS_MACHINE, Some(here), &hello, cx);
            let (placeholder, _peer) = relay_pair();
            remote::serve_machine(studio.clone(), placeholder, &hello, Vec::new(), cx);
            remote::reconnect(&studio.fingerprint, Some(there), &hello, cx);
            settings.update(cx, |settings, cx| settings.show_remote_access(cx));
        });
        // Narrow: the switch and the question still fit.
        cx.simulate_resize(size(px(560.), px(900.)));
        let state = |last: u8, by_hand: bool| State {
            address: Some([100, 64, 0, last].into()),
            port: 47473,
            name: format!("m{last}"),
            receives: true,
            by_hand,
            ..State::default()
        };
        let mut servers = [(here_relay, state(1, false)), (there_relay, state(2, true))];
        until(&mut cx, &mut servers, OFF);
        // Asked in place before the first time; no answer changes nothing.
        click(OFF, &mut cx);
        until(&mut cx, &mut servers, "remote-agents-question");
        let cancel = cx.debug_bounds("remote-agents-cancel").unwrap();
        assert!(cancel.right() <= px(560.), "{cancel:?}");
        click("remote-agents-cancel", &mut cx);
        until(&mut cx, &mut servers, OFF);
        assert!(cx.debug_bounds("remote-agents-question").is_none());
        // By keyboard, from the switch the click leaves focused: asked, taken
        // back, asked again.
        click(OFF, &mut cx);
        until(&mut cx, &mut servers, "remote-agents-question");
        press_space(&mut cx);
        until(&mut cx, &mut servers, OFF);
        assert!(cx.debug_bounds("remote-agents-question").is_none());
        press_space(&mut cx);
        until(&mut cx, &mut servers, "remote-agents-question");
        click("remote-agents-turn-on", &mut cx);
        cx.run_until_parked();
        until(&mut cx, &mut servers, ON);
        assert!(cx.debug_bounds("remote-agents-question").is_none());
        // Its intercom stopped there: said under it, with what to do.
        servers[1].1.failed = Some("not_running".into());
        servers[1].0.send(&servers[1].1.message()).unwrap();
        until(&mut cx, &mut servers, "remote-agents-again");
        servers[1].1.failed = None;
        click("remote-agents-again", &mut cx);
        let deadline = Instant::now() + Duration::from_secs(5);
        while cx.debug_bounds("remote-agents-again").is_some() {
            assert!(Instant::now() < deadline, "the notice stays");
            until(&mut cx, &mut servers, ON);
        }
        // Off at once, and on again without the question.
        click(ON, &mut cx);
        until(&mut cx, &mut servers, OFF);
        click(OFF, &mut cx);
        until(&mut cx, &mut servers, ON);
        // What it says of a port is the one its server has.
        servers[1].1.port = 50123;
        servers[1].1.failed = Some("firewall".into());
        servers[1].0.send(&servers[1].1.message()).unwrap();
        const BLOCKED: &str = "remote-agents-trouble:A firewall on studio blocks port 50123. \
                               Allow it, then try again.";
        until(&mut cx, &mut servers, BLOCKED);
        // Removed while this computer's server can't undo its side: it is said
        // there until it can.
        cx.update(|_, cx| {
            remote::reconnect(THIS_MACHINE, None, &hello, cx);
            remote::remove_machine(&studio.fingerprint, cx);
        });
        const ALLOWED: &str = "remote-agents-still-allowed";
        until(&mut cx, &mut servers, ALLOWED);
        let (here, here_relay) = relay_pair();
        servers[0].0 = here_relay;
        cx.update(|_, cx| remote::reconnect(THIS_MACHINE, Some(here), &hello, cx));
        let deadline = Instant::now() + Duration::from_secs(5);
        while cx.debug_bounds(ALLOWED).is_some() {
            assert!(Instant::now() < deadline, "the notice stays");
            until(&mut cx, &mut servers, "settings-body");
        }
        assert!(servers[0].1.links.is_empty());
    }

    #[cfg(unix)]
    #[gpui::test]
    fn hibernation_idle_timeout_configuration_follows_the_owner_relay(cx: &mut TestAppContext) {
        use gentle_core::remote_machines::{SshAddress, THIS_MACHINE};
        use gpui_kit::{Modifiers, ScrollDelta, ScrollEvent, VisualTestContext, point, px, size};
        use pi_rpc::remote::{Connection, Stream};
        use serde_json::{Value, json};
        use std::{
            os::unix::net::UnixStream,
            time::{Duration, Instant},
        };

        use crate::features::remote;

        fn relay_pair() -> (Connection, Connection) {
            let (desktop, relay) = UnixStream::pair().unwrap();
            (
                Connection::plain(Stream::Unix(desktop), "desktop".into()).unwrap(),
                Connection::plain(Stream::Unix(relay), "relay".into()).unwrap(),
            )
        }

        fn draw(cx: &mut VisualTestContext) {
            cx.run_until_parked();
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
        }

        fn until<T>(
            cx: &mut VisualTestContext,
            what: &str,
            mut seen: impl FnMut(&mut VisualTestContext) -> Option<T>,
        ) -> T {
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                draw(cx);
                if let Some(result) = seen(cx) {
                    return result;
                }
                assert!(Instant::now() < deadline, "timed out waiting for {what}");
                std::thread::sleep(Duration::from_millis(2));
            }
        }

        fn request_of(cx: &mut VisualTestContext, relay: &Connection, kind: &str) -> Value {
            let incoming = relay.incoming();
            until(cx, kind, |_| {
                std::iter::from_fn(|| incoming.try_recv().ok()).find(|msg| msg["type"] == kind)
            })
        }

        fn request(cx: &mut VisualTestContext, relay: &Connection) -> Value {
            request_of(cx, relay, "idle_timeout")
        }

        let (settings, mut cx) = settings_capture_window(cx);
        let owner = remote::SavedMachine::over_ssh(&SshAddress::parse("me@studio").unwrap());
        let old = remote::SavedMachine::over_ssh(&SshAddress::parse("me@old").unwrap());
        let (local, local_relay) = relay_pair();
        let (remote, remote_relay) = relay_pair();
        let (old_remote, old_relay) = relay_pair();
        let old_hello = json!({"type":"hello", "version":1});
        // This computer's server is from before the second setting.
        let hello = json!({"type":"hello", "version":1,"idleTimeout":true});
        let newer = json!({"type":"hello", "version":1,"idleTimeout":true,"closeAsleep":true});
        cx.update(|_, cx| {
            remote::load(None, None, false, cx);
            remote::set_this_machine(remote::MachineState::Connecting, cx);
            remote::reconnect(THIS_MACHINE, Some(local), &hello, cx);
            for (saved, desktop, hello) in
                [(&old, old_remote, &old_hello), (&owner, remote, &newer)]
            {
                let (placeholder, _peer) = relay_pair();
                remote::serve_machine(saved.clone(), placeholder, &old_hello, Vec::new(), cx);
                remote::reconnect(&saved.fingerprint, Some(desktop), hello, cx);
            }
            settings.update(cx, |settings, cx| settings.show_remote_access(cx));
        });
        cx.simulate_resize(size(px(1200.), px(900.)));
        draw(&mut cx);
        assert!(
            cx.debug_bounds("idle-timeout:local://this-machine")
                .is_some(),
            "the local owner control is shown"
        );
        assert!(
            cx.debug_bounds("idle-timeout:ssh://me@studio").is_some(),
            "the remote owner control is shown"
        );
        assert!(
            cx.debug_bounds("idle-timeout:ssh://me@old").is_none(),
            "a relay that doesn't advertise the owner capability has no control"
        );
        assert!(
            cx.debug_bounds("close-asleep:ssh://me@studio").is_some(),
            "a server that closes sleeping sessions offers when"
        );
        for older in [
            "close-asleep:local://this-machine",
            "close-asleep:ssh://me@old",
        ] {
            assert!(
                cx.debug_bounds(older).is_none(),
                "an older server offers {older}"
            );
        }

        for (relay, seconds) in [(&local_relay, 61), (&remote_relay, 1800)] {
            let get = request(&mut cx, relay);
            assert_eq!(get, json!({"type":"idle_timeout", "id":get["id"]}));
            relay
                .send(&json!({"type":"idle_timeout", "id":get["id"], "seconds":seconds}))
                .unwrap();
        }
        // Off until the server says otherwise; a choice shows once it is saved.
        let get = request_of(&mut cx, &remote_relay, "close_asleep");
        assert_eq!(get, json!({"type":"close_asleep", "id":get["id"]}));
        remote_relay
            .send(&json!({"type":"close_asleep", "id":get["id"], "seconds":0}))
            .unwrap();
        let off = "close-asleep:ssh://me@studio:Never";
        let picker = until(&mut cx, off, |cx| cx.debug_bounds(off));
        let body = cx.debug_bounds("settings-body").expect("settings body");
        cx.simulate_event(ScrollEvent {
            position: body.center(),
            delta: ScrollDelta::Pixels(point(px(0.), body.center().y - picker.center().y)),
            ..Default::default()
        });
        draw(&mut cx);
        let picker = cx.debug_bounds(off).unwrap();
        assert!(body.contains(&picker.center()), "the picker is in view");
        cx.simulate_click(picker.center(), Modifiers::none());
        draw(&mut cx);
        for preset in [
            "close-asleep-choice:0",
            "close-asleep-choice:3600",
            "close-asleep-choice:14400",
            "close-asleep-choice:28800",
            "close-asleep-choice:86400",
            "close-asleep-choice:259200",
            "close-asleep-choice:604800",
        ] {
            assert!(cx.debug_bounds(preset).is_some(), "missing preset {preset}");
        }
        let day = cx.debug_bounds("close-asleep-choice:86400").unwrap();
        cx.simulate_click(day.center(), Modifiers::none());
        let set = request_of(&mut cx, &remote_relay, "close_asleep");
        assert_eq!(
            set,
            json!({"type":"close_asleep", "id":set["id"], "seconds":86400})
        );
        assert!(cx.debug_bounds(off).is_some(), "shown before it was saved");
        remote_relay
            .send(&json!({"type":"close_asleep", "id":set["id"], "seconds":86400}))
            .unwrap();
        let day = "close-asleep:ssh://me@studio:After 24 hours";
        until(&mut cx, day, |cx| cx.debug_bounds(day));

        let custom = "idle-timeout:local://this-machine:After 61 seconds";
        until(&mut cx, custom, |cx| cx.debug_bounds(custom));
        let previous = "idle-timeout:ssh://me@studio:After 30 minutes";
        let mut picker = until(&mut cx, previous, |cx| cx.debug_bounds(previous));
        let body = cx.debug_bounds("settings-body").expect("settings body");
        // Debug bounds include controls clipped by the scroll viewport.
        if !body.contains(&picker.center()) {
            cx.simulate_event(ScrollEvent {
                position: body.center(),
                delta: ScrollDelta::Pixels(point(px(0.), body.center().y - picker.center().y)),
                ..Default::default()
            });
            draw(&mut cx);
            picker = cx.debug_bounds(previous).expect("the remote owner picker");
        }
        assert!(body.contains(&picker.center()), "the picker is in view");
        cx.simulate_click(picker.center(), Modifiers::none());
        draw(&mut cx);
        for preset in [
            "idle-timeout-choice:0",
            "idle-timeout-choice:300",
            "idle-timeout-choice:900",
            "idle-timeout-choice:1800",
            "idle-timeout-choice:3600",
            "idle-timeout-choice:7200",
        ] {
            assert!(cx.debug_bounds(preset).is_some(), "missing preset {preset}");
        }
        assert!(cx.debug_bounds("idle-timeout-choice:61").is_none());
        let current = cx.debug_bounds("idle-timeout-choice:1800").unwrap();
        cx.simulate_click(current.center(), Modifiers::none());
        let set = request(&mut cx, &remote_relay);
        assert_eq!(
            set,
            json!({"type":"idle_timeout", "id":set["id"], "seconds":1800}),
            "explicitly choosing the displayed preset still sends a set"
        );
        assert!(
            cx.debug_bounds(previous).is_some(),
            "keep the previous value while waiting for the server"
        );
        let error = "the idle sweep worker could not start";
        remote_relay
            .send(&json!({"type":"error", "id":set["id"], "message":error}))
            .unwrap();
        let refused = "idle-timeout:ssh://me@studio:error:the idle sweep worker could not start";
        until(&mut cx, refused, |cx| cx.debug_bounds(refused));
        let picker = cx
            .debug_bounds(previous)
            .expect("the refused write kept the previous choice");

        cx.simulate_click(picker.center(), Modifiers::none());
        draw(&mut cx);
        let fifteen = cx.debug_bounds("idle-timeout-choice:900").unwrap();
        cx.simulate_click(fifteen.center(), Modifiers::none());
        let silent = request(&mut cx, &remote_relay);
        assert_eq!(silent["seconds"], 900);
        draw(&mut cx);

        let deadline_error = "idle-timeout:ssh://me@studio:error:The server did not confirm the idle timeout. Try again.";
        cx.executor().advance_clock(Duration::from_secs(9));
        draw(&mut cx);
        assert!(cx.debug_bounds(deadline_error).is_none());
        let picker = cx.debug_bounds(previous).unwrap();
        cx.simulate_click(picker.center(), Modifiers::none());
        draw(&mut cx);
        assert!(cx.debug_bounds("idle-timeout-choice:0").is_none());

        cx.executor().advance_clock(Duration::from_secs(1));
        draw(&mut cx);
        assert!(
            cx.debug_bounds(deadline_error).is_some(),
            "a silent request must show an error at its deadline"
        );
        let picker = cx
            .debug_bounds(previous)
            .expect("the deadline kept the last confirmed value");
        cx.simulate_click(picker.center(), Modifiers::none());
        draw(&mut cx);
        let never = cx
            .debug_bounds("idle-timeout-choice:0")
            .expect("the dropdown offers Never");
        cx.simulate_click(never.center(), Modifiers::none());
        let off = request(&mut cx, &remote_relay);
        assert_ne!(off["id"], silent["id"]);
        assert_eq!(
            off,
            json!({"type":"idle_timeout", "id":off["id"], "seconds":0}),
            "the failed choice was sent only once"
        );
        remote_relay
            .send(&json!({"type":"idle_timeout", "id":off["id"], "seconds":0}))
            .unwrap();
        let disabled = "idle-timeout:ssh://me@studio:Never";
        until(&mut cx, disabled, |cx| cx.debug_bounds(disabled));
        assert!(cx.debug_bounds(refused).is_none());
        assert!(cx.debug_bounds(deadline_error).is_none());

        // A later listing is a barrier: the receiver will have handled the
        // old reply by the time it handles this listing on the same connection.
        remote_relay
            .send(&json!({"type":"idle_timeout", "id":silent["id"], "seconds":900}))
            .unwrap();
        remote_relay
            .send(&json!({"type":"sessions", "sessions":[{"id":"late", "title":"Late"}]}))
            .unwrap();
        until(&mut cx, "a listing after the late reply", |cx| {
            cx.update(|_, cx| {
                remote::get(cx)?
                    .machines()
                    .iter()
                    .find(|machine| machine.saved.fingerprint == owner.fingerprint)?
                    .sessions
                    .iter()
                    .any(|session| session.id == "late")
                    .then_some(())
            })
        });
        assert!(cx.debug_bounds(disabled).is_some());
        assert!(cx.debug_bounds(deadline_error).is_none());
        assert!(remote_relay.incoming().try_recv().is_err());
        assert_eq!(
            std::iter::from_fn(|| old_relay.incoming().try_recv().ok()).collect::<Vec<_>>(),
            [json!({"type":"list"})]
        );

        for (width, rem) in [(560., 24.), (900., 16.), (1200., 12.8)] {
            cx.simulate_resize(size(px(width), px(900.)));
            cx.update(|window, _| window.set_rem_size(px(rem)));
            draw(&mut cx);
            let row = cx.debug_bounds("idle-timeout:ssh://me@studio").unwrap();
            let picker = cx.debug_bounds(disabled).unwrap();
            assert!(
                row.left() <= picker.left() && picker.right() <= row.right(),
                "width {width}, rem {rem}"
            );
        }
    }

    fn activate_split(
        cx: &mut TestAppContext,
        label: &'static str,
        expected: super::super::PaneKind,
    ) {
        use std::rc::Rc;

        use super::super::{Invisible, PaneItem, PaneKind};
        let starts = Rc::new(std::cell::Cell::new(0));
        let (workspace, mut cx) = workspace_window(cx);
        cx.update(|window, cx| {
            if expected == PaneKind::Agent {
                cx.set_global(crate::features::session::InertTestBackend(starts.clone()));
            }
            crate::features::files::init(cx);
            cx.set_global(PaneFactories {
                terminal: Some(Rc::new(|_, _, cx| PaneItem {
                    kind: PaneKind::Terminal,
                    view: cx.new(|_| Invisible).into(),
                    focus: cx.focus_handle(),
                    title: Rc::new(|_| "Terminal".into()),
                    unsaved: None,
                })),
                ..Default::default()
            });
            workspace.update(cx, |ws, cx| {
                let pane = ws
                    .new_factory_pane(PaneKind::Terminal, std::env::temp_dir(), window, cx)
                    .unwrap();
                ws.push_pane_tab(pane, window, cx);
            });
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        let original = workspace.read_with(&cx, |ws, _| ws.focused_pane().unwrap());
        let at = cx
            .debug_bounds("title-layout-trigger")
            .expect("layout button")
            .center();
        cx.simulate_click(at, gpui_kit::Modifiers::none());
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        let at = cx.debug_bounds(label).expect("split menu entry").center();
        cx.simulate_click(at, gpui_kit::Modifiers::none());
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        cx.run_until_parked();
        workspace.read_with(&cx, |ws, _| {
            let leaves = ws.tab().unwrap().leaves();
            assert_eq!(leaves.len(), 2);
            assert!(leaves.contains(&original), "original pane preserved");
            assert_eq!(ws.panes[&original].item.kind, PaneKind::Terminal);
            let added = *leaves.iter().find(|id| **id != original).unwrap();
            assert_eq!(ws.panes[&added].item.kind, expected);
            if expected == PaneKind::Agent {
                assert!(ws.panes[&added].session.is_some(), "real session view");
            }
        });
        assert_eq!(starts.get(), usize::from(expected == PaneKind::Agent));
    }

    #[gpui::test]
    fn pane_zoom_restores_the_live_split(cx: &mut TestAppContext) {
        if isolated("features::workspace::view::tests::pane_zoom_restores_the_live_split") {
            return;
        }
        let starts = Rc::new(std::cell::Cell::new(0));
        let (workspace, mut cx) = workspace_window(cx);
        let (agent, terminal, tree) = cx.update(|window, cx| {
            cx.set_global(crate::features::session::InertTestBackend(starts.clone()));
            crate::features::files::init(cx);
            cx.set_global(PaneFactories {
                terminal: Some(Rc::new(|_, _, cx| PaneItem {
                    kind: PaneKind::Terminal,
                    view: cx.new(|_| Invisible).into(),
                    focus: cx.focus_handle(),
                    title: Rc::new(|_| "Terminal".into()),
                    unsaved: None,
                })),
                ..Default::default()
            });
            workspace.update(cx, |ws, cx| {
                ws.open_tab(
                    PaneKind::Agent,
                    std::env::temp_dir(),
                    None,
                    None,
                    window,
                    cx,
                );
                let agent = ws.focused_pane().unwrap();
                ws.on_new_terminal_pane(&super::super::NewTerminalPane, window, cx);
                let terminal = ws.focused_pane().unwrap();
                assert_ne!(agent, terminal);
                let tree = ws.tab_mut().unwrap().built_tree_mut().unwrap();
                assert!(tree.set_ratio(&[], 0.37));
                (agent, terminal, tree.clone())
            })
        });
        let entities =
            |ws: &Workspace| [agent, terminal].map(|id| ws.panes[&id].item.view.entity_id());
        let original = workspace.read_with(&cx, |ws, _| entities(ws));
        let menu = |label: &'static str, cx: &mut gpui_kit::VisualTestContext| {
            for target in ["title-layout-trigger", label] {
                cx.run_until_parked();
                cx.update(|window, cx| {
                    let _ = window.draw(cx);
                });
                let at = cx
                    .debug_bounds(target)
                    .unwrap_or_else(|| panic!("missing {target}"))
                    .center();
                cx.simulate_click(at, gpui_kit::Modifiers::none());
            }
            cx.run_until_parked();
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
        };
        menu("Zoom pane", &mut cx);
        assert!(cx.debug_bounds("workspace-sibling-pane").is_none());
        let zoom_width = cx
            .debug_bounds("workspace-focused-pane")
            .unwrap()
            .size
            .width;
        workspace.read_with(&cx, |ws, _| assert!(!ws.web_shown.contains(&agent)));
        menu("Restore split", &mut cx);
        assert!(cx.debug_bounds("workspace-sibling-pane").is_some());
        assert!(
            cx.debug_bounds("workspace-focused-pane")
                .unwrap()
                .size
                .width
                < zoom_width
        );
        workspace.read_with(&cx, |ws, _| {
            assert!(ws.web_shown.contains(&agent));
            assert_eq!(ws.tab().unwrap().built_tree(), Some(&tree));
            assert_eq!(ws.focused_pane(), Some(terminal));
            assert_eq!(entities(ws), original);
        });

        // Zoom the agent too. Leaving its tab (or workspace) must never
        // apply zoom to the destination or lose the original tab's split.
        cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| ws.focus_pane(agent, window, cx));
        });
        menu("Zoom pane", &mut cx);
        assert!(cx.debug_bounds("workspace-sibling-pane").is_none());
        cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                assert!(ws.web_shown.contains(&agent));
                ws.open_tab(
                    PaneKind::Terminal,
                    std::env::temp_dir(),
                    None,
                    None,
                    window,
                    cx,
                );
                assert_eq!(ws.tab().unwrap().state.zoomed_pane(), None);
                ws.activate(0, window, cx);
                ws.switch_workspace(1, window, cx);
                assert!(ws.tab().is_none());
                ws.switch_workspace(0, window, cx);
                assert_eq!(ws.tab().unwrap().state.zoomed_pane(), Some(agent));
                assert_eq!(ws.tab().unwrap().built_tree(), Some(&tree));
                assert_eq!(entities(ws), original);
                ws.close_pane_now(agent, window, cx);
                assert_eq!(ws.focused_pane(), Some(terminal));
                assert_eq!(ws.tab().unwrap().state.zoomed_pane(), None);
                assert_eq!(ws.panes[&terminal].item.view.entity_id(), original[1]);
            });
        });
        assert_eq!(starts.get(), 1);
    }

    #[gpui::test]
    fn layout_menu_split_with_agent_activates(cx: &mut TestAppContext) {
        if isolated("features::workspace::view::tests::layout_menu_split_with_agent_activates") {
            return;
        }
        activate_split(cx, "Split with agent", super::super::PaneKind::Agent);
    }

    #[gpui::test]
    fn layout_menu_split_with_terminal_activates(cx: &mut TestAppContext) {
        if isolated("features::workspace::view::tests::layout_menu_split_with_terminal_activates") {
            return;
        }
        activate_split(cx, "Split with terminal", super::super::PaneKind::Terminal);
    }

    /// Hiding the Files sidebar must hand the keyboard back to the active
    /// pane when the sidebar (its tree or its docked Git panel) had focus.
    /// Before the fix, focus stayed on a focus handle that was no longer
    /// rendered, the dispatch path left the workspace, and every shortcut died.
    #[gpui::test]
    fn hiding_the_files_sidebar_returns_focus_to_the_active_pane(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        cx.update(|cx| {
            crate::shared::themes::init(cx);
            crate::shared::backdrop::init(cx);
            crate::features::browser::init(cx);
            crate::features::app_update::init(cx);
            crate::features::hydration::init(cx);
            crate::features::files::init(cx);
            cx.set_global(PaneFactories::default());
        });
        let root = std::env::temp_dir().join(format!("gs-sidebar-focus-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        struct Cleanup(std::path::PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let _cleanup = Cleanup(root.clone());

        let opening = cx.update(|cx| {
            let root = root.clone();
            gpui_kit::open_window(WindowOptions::default(), cx, move |window, cx| {
                let tree = cx
                    .new(|cx| crate::features::files::FileTreeView::new(root.clone(), window, cx));
                cx.new(|cx| {
                    let mut ws = Workspace {
                        spaces: vec![Space::new("A".into(), root.clone())],
                        current: 0,
                        panes: HashMap::new(),
                        next_id: 1,
                        tab_stamps: HashMap::new(),
                        last_stamp: 0,
                        home: None,
                        welcomed: Default::default(),
                        default_model_read: None,
                        checking_setup: false,
                        rails_motion: Default::default(),
                        command_center: None,
                        overlay: None,
                        floating_terminal: None,
                        web_shown: Default::default(),
                        sidebar: Some(tree),
                        sidebar_cwd: None,
                        sidebar_memory_active: false,
                        sidebar_memory: None,
                        sidebar_agents_active: false,
                        sidebar_agents: None,
                        sidebar_history_active: false,
                        sidebar_history: None,
                        history_choices: Vec::new(),
                        sidebar_visible: true,
                        layout_profiles: crate::features::workspaces::LayoutProfiles::default(),
                        tab_layout: TabLayout::Horizontal,
                        tabs_sidebar_motion: Default::default(),
                        files_sidebar_motion: Default::default(),
                        tabs_sidebar_width: gentle_core::workspaces::SIDEBAR_DEFAULT_WIDTH,
                        files_sidebar_width: gentle_core::workspaces::SIDEBAR_DEFAULT_WIDTH,
                        sidebar_compact: false,
                        tabs_sidebar_hidden: false,
                        badge_picker: None,
                        bots: Default::default(),
                        open_menu: None,
                        workspace_rename: None,
                        tab_selection: None,
                        tab_search: cx.new(|cx| InputState::new(window, cx)),
                        save_task: Some(gpui_kit::Task::ready(())),
                        _title_poll: gpui_kit::Task::ready(()),
                        _lifecycle: Vec::new(),
                        notices: cx.new(|_| Notices::default()),
                        renaming: None,
                        surge: None,
                        surge_runs: 0,
                        _surge_end: None,
                        stages: Vec::new(),
                        next_stage: 1,
                        opened_outside: Default::default(),
                        canvas_outside: Default::default(),
                        browser_dock_drag: None,
                        browser_dock_room: Default::default(),
                        resume_welcome: None,
                        drop_hint: None,
                        closed: Vec::new(),
                        music: cx.new(|cx| Music::new(window, cx)),
                        devices: cx.new(DevicePanel::new),
                        focus: cx.focus_handle(),
                        right_sidebar_focus: cx.focus_handle(),
                        shell_check: Default::default(),
                        pane_mode: false,
                        pane_mode_focus: cx.focus_handle(),
                        leader: None,
                        selected_machine: None,
                        tab_remote_roots: HashMap::new(),
                        remote_closed: Default::default(),
                        resuming_there: Vec::new(),
                        which_key: None,
                        tab_list: crate::features::workspace::sidebars::TabList::new(cx),
                        recent_folders: Vec::new(),
                        collapsed_project_groups: Vec::new(),
                        project_group_styles: Vec::new(),
                        group_logos: Default::default(),
                        group_rename: None,
                        machine_spaces: Default::default(),
                    };
                    ws.panes.insert(
                        1,
                        Pane {
                            item: PaneItem {
                                kind: PaneKind::Terminal,
                                view: cx.new(|_| Invisible).into(),
                                focus: cx.focus_handle(),
                                title: Rc::new(|_| "Terminal".into()),
                                unsaved: None,
                            },
                            session: None,
                            cwd: root.clone(),
                            path: None,
                            session_file: None,
                            conversation: 0,
                            title: "Terminal".into(),
                            running: false,
                            needs_you: false,
                            asked: false,
                            done_unseen: false,
                            seen_run: 0,
                            todo: None,
                            _subscriptions: Vec::new(),
                        },
                    );
                    ws.spaces[0].tabs.push(Tab {
                        id: 1,
                        pinned: false,
                        state: TabState::Built {
                            zoomed: false,
                            tree: PaneTree::Leaf(1),
                            focused: 1,
                        },
                    });
                    ws
                })
            })
        });
        let (window_handle, workspace) = cx.foreground_executor().block_test(opening).unwrap();
        let mut cx = gpui_kit::VisualTestContext::from_window(window_handle, cx);
        cx.run_until_parked();

        // Focus the Files tree, then draw so the dispatch tree is current.
        cx.update(|window, cx| {
            let tree = workspace.read(cx).sidebar.clone().unwrap();
            let tree_focus = tree.read(cx).focus_handle(cx);
            tree_focus.focus(window, cx);
            let _ = window.draw(cx);
            assert!(tree_focus.is_focused(window));
        });

        // ⌘B hides the sidebar while its tree owns the keyboard.
        cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| ws.toggle_sidebar(window, cx));
        });
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });

        // Focus is back on the active pane, not the now-hidden tree.
        cx.update(|window, cx| {
            let pane_focus = workspace.read(cx).panes[&1].item.focus.clone();
            assert!(!workspace.read(cx).sidebar_visible);
            assert!(pane_focus.is_focused(window));
        });
    }

    /// An agent closed by accident is resumed from Sessions: with no agent
    /// left in the workspace (only a terminal), the picked conversation opens
    /// in a new agent tab. Before the fix the pick matched the terminal's
    /// folder, found no agent there to switch, and nothing happened.
    #[gpui::test]
    fn resuming_with_no_agent_left_opens_it_in_a_new_tab(cx: &mut TestAppContext) {
        use crate::features::sessions::SessionsEvent;

        let (workspace, mut cx) = workspace_window(cx);
        let root = std::env::temp_dir();
        let file = root.join("closed-by-accident.jsonl");
        cx.update(|window, cx| {
            cx.set_global(crate::features::session::InertTestBackend(
                Default::default(),
            ));
            cx.set_global(PaneFactories {
                terminal: Some(Rc::new(|_, _, cx| PaneItem {
                    kind: PaneKind::Terminal,
                    view: cx.new(|_| Invisible).into(),
                    focus: cx.focus_handle(),
                    title: Rc::new(|_| "Terminal".into()),
                    unsaved: None,
                })),
                ..Default::default()
            });
            workspace.update(cx, |ws, cx| {
                let pane = ws
                    .new_factory_pane(PaneKind::Terminal, root.clone(), window, cx)
                    .unwrap();
                ws.push_pane_tab(pane, window, cx);
                ws.open_sessions(window, cx);
            });
        });
        cx.run_until_parked();
        let sessions = workspace.read_with(&cx, |ws, _| match &ws.overlay {
            Some((super::super::Overlay::Sessions(view), _)) => view.clone(),
            _ => panic!("Sessions is open"),
        });
        cx.update(|_, cx| {
            sessions.update(cx, |_, cx| {
                cx.emit(SessionsEvent::Open {
                    path: file.clone(),
                    cwd: root.clone(),
                })
            });
        });
        cx.run_until_parked();
        workspace.read_with(&cx, |ws, _| {
            assert!(ws.overlay.is_none(), "Sessions closed");
            let resumed = ws
                .panes
                .values()
                .find(|pane| pane.item.kind == PaneKind::Agent)
                .expect("a new agent tab");
            assert_eq!(resumed.session_file.as_ref(), Some(&file));
            assert_eq!(resumed.cwd, root);
        });
    }

    /// One toast drawn alone, so a test can find it and click it.
    struct ToastHost(gpui_kit::Entity<gpui_kit::component::notification::Notification>);

    impl gpui_kit::Render for ToastHost {
        fn render(
            &mut self,
            _: &mut gpui_kit::Window,
            _: &mut gpui_kit::Context<Self>,
        ) -> impl gpui_kit::IntoElement {
            use gpui_kit::{InteractiveElement as _, ParentElement as _};
            gpui_kit::div().child(
                gpui_kit::div()
                    .debug_selector(|| "agent-toast".into())
                    .child(self.0.clone()),
            )
        }
    }

    /// Workspace A shows a terminal tab over an agent tab, workspace B is
    /// shown, and that agent finishes a task: its "Task done" toast and the
    /// agent's pane.
    fn agent_toast_elsewhere(
        workspace: &gpui_kit::Entity<Workspace>,
        cx: &mut gpui_kit::VisualTestContext,
    ) -> (
        gpui_kit::Entity<gpui_kit::component::notification::Notification>,
        super::super::PaneId,
        gpui_kit::Entity<crate::features::session::SessionView>,
    ) {
        use gentle_core::tools::TodoTask;
        use gpui_kit::component::WindowExt as _;

        let task = |status: &str| TodoTask {
            title: "Wire the toast".into(),
            status: status.into(),
            note: None,
        };
        let (agent, session) = cx.update(|window, cx| {
            cx.set_global(crate::features::session::InertTestBackend(
                Default::default(),
            ));
            crate::features::session::todo_style::set_test_toasts(true, cx);
            cx.set_global(PaneFactories {
                terminal: Some(Rc::new(|_, _, cx| PaneItem {
                    kind: PaneKind::Terminal,
                    view: cx.new(|_| Invisible).into(),
                    focus: cx.focus_handle(),
                    title: Rc::new(|_| "Terminal".into()),
                    unsaved: None,
                })),
                ..Default::default()
            });
            workspace.update(cx, |ws, cx| {
                let root = ws.root();
                ws.open_tab(PaneKind::Agent, root.clone(), None, None, window, cx);
                let agent = ws.focused_pane().unwrap();
                let session = ws.active_session().unwrap();
                ws.open_tab(PaneKind::Terminal, root.clone(), None, None, window, cx);
                ws.switch_workspace(1, window, cx);
                ws.open_tab(PaneKind::Terminal, root, None, None, window, cx);
                (agent, session)
            })
        });
        cx.run_until_parked();
        session.update(cx, |session, cx| {
            session.apply_todo(vec![task("pending")], cx);
            session.apply_todo(vec![task("done")], cx);
        });
        cx.run_until_parked();
        let toast = cx.update(|window, cx| window.notifications(cx).last().cloned());
        (toast.expect("the agent's toast"), agent, session)
    }

    /// Click `toast`, drawn in a window of its own (without its slide-in, so
    /// it is where it lands).
    fn click_toast(
        cx: &mut TestAppContext,
        toast: gpui_kit::Entity<gpui_kit::component::notification::Notification>,
    ) {
        cx.update(|cx| cx.set_reduce_motion(true));
        let (_, cx) = cx.add_window_view(|_, _| ToastHost(toast));
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        let at = cx.debug_bounds("agent-toast").expect("the toast").center();
        cx.simulate_click(at, gpui_kit::Modifiers::none());
        cx.run_until_parked();
    }

    /// A toast an agent raised, clicked while another workspace shows: the
    /// window shows that agent (its workspace, its tab, its pane, focused)
    /// and its task list stays folded, so it isn't left open for later visits.
    #[gpui::test]
    fn toast_opens_agent_in_another_workspace(cx: &mut TestAppContext) {
        if isolated("features::workspace::view::tests::toast_opens_agent_in_another_workspace") {
            return;
        }
        let (workspace, mut wcx) = workspace_window(cx);
        let (toast, agent, session) = agent_toast_elsewhere(&workspace, &mut wcx);
        workspace.read_with(&wcx, |ws, _| {
            assert_eq!(ws.current, 1);
            assert_ne!(ws.focused_pane(), Some(agent));
        });
        assert!(!session.read_with(&wcx, |s, _| s.todo_open()));

        click_toast(cx, toast);
        wcx.run_until_parked();

        assert!(!session.read_with(&wcx, |s, _| s.todo_open()));
        wcx.update(|window, cx| {
            let ws = workspace.read(cx);
            assert_eq!(ws.current, 0, "the agent's workspace");
            assert_eq!(ws.spaces[0].active, 0, "the agent's tab");
            assert_eq!(ws.focused_pane(), Some(agent), "the agent's pane");
            assert!(ws.panes[&agent].item.focus.contains_focused(window, cx));
        });
    }

    /// The agent behind a toast was closed: a click on it changes nothing.
    #[gpui::test]
    fn toast_opens_agent_noop_once_closed(cx: &mut TestAppContext) {
        if isolated("features::workspace::view::tests::toast_opens_agent_noop_once_closed") {
            return;
        }
        let (workspace, mut wcx) = workspace_window(cx);
        let (toast, agent, session) = agent_toast_elsewhere(&workspace, &mut wcx);
        let shown = wcx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                ws.switch_workspace(0, window, cx);
                ws.close_pane_now(agent, window, cx);
                ws.switch_workspace(1, window, cx);
                ws.focused_pane()
            })
        });
        drop(session);
        wcx.run_until_parked();

        click_toast(cx, toast);
        wcx.run_until_parked();

        workspace.read_with(&wcx, |ws, _| {
            assert_eq!(ws.current, 1);
            assert_eq!(ws.focused_pane(), shown);
            assert!(!ws.panes.contains_key(&agent));
            assert_eq!(ws.spaces[0].tabs.len(), 1);
        });
    }

    /// A workspace showing a tab that follows another machine's session
    /// (its machine isn't known here, so it never connects), with a
    /// terminal factory that would open one.
    fn with_remote_tab(
        cx: &mut TestAppContext,
    ) -> (gpui_kit::Entity<Workspace>, gpui_kit::VisualTestContext) {
        let (workspace, mut cx) = workspace_window(cx);
        cx.update(|window, cx| {
            crate::features::files::init(cx);
            cx.set_global(PaneFactories {
                terminal: Some(Rc::new(|_, _, cx| PaneItem {
                    kind: PaneKind::Terminal,
                    view: cx.new(|_| Invisible).into(),
                    focus: cx.focus_handle(),
                    title: Rc::new(|_| "Terminal".into()),
                    unsaved: None,
                })),
                ..Default::default()
            });
            let at = crate::features::remote::SessionRef {
                machine: "SHA256:unknown".into(),
                machine_name: "studio".into(),
                session: "7".into(),
                title: "agent".into(),
            };
            workspace.update(cx, |ws, cx| {
                ws.on_open_remote_session(&crate::features::remote::OpenSession(at), window, cx)
            });
        });
        cx.run_until_parked();
        (workspace, cx)
    }

    #[gpui::test]
    fn resume_enter_opens_sessions_from_local_and_remote_tabs(cx: &mut TestAppContext) {
        if isolated(
            "features::workspace::view::tests::resume_enter_opens_sessions_from_local_and_remote_tabs",
        ) {
            return;
        }
        let (workspace, mut cx) = with_remote_tab(cx);
        for remote in [true, false] {
            let composer = cx.update(|window, cx| {
                workspace.update(cx, |ws, cx| {
                    if !remote {
                        ws.close_overlay(window, cx);
                        cx.set_global(crate::features::session::InertTestBackend(
                            Default::default(),
                        ));
                        ws.open_tab(PaneKind::Agent, ws.root(), None, None, window, cx);
                    }
                    let session = ws.active_session().unwrap();
                    assert_eq!(session.read(cx).remote_session().is_some(), remote);
                    session.read(cx).composer()
                })
            });
            cx.run_until_parked();
            cx.update(|window, cx| {
                composer.update(cx, |state, cx| {
                    state.focus(window, cx);
                    state.set_value("/resume", window, cx);
                    state.set_cursor_position(
                        gpui_kit::component::input::Position::new(0, 7),
                        window,
                        cx,
                    );
                });
            });
            cx.run_until_parked();
            cx.update(|window, cx| {
                assert!(composer.focus_handle(cx).is_focused(window));
                assert_eq!(composer.read(cx).value().to_string(), "/resume");
            });
            cx.simulate_keystrokes("enter");
            cx.run_until_parked();
            workspace.read_with(&cx, |ws, cx| {
                assert!(composer.read(cx).value().is_empty());
                assert!(
                    matches!(ws.overlay, Some((super::super::Overlay::Sessions(_), _))),
                    "Sessions stays open (remote: {remote})"
                );
            });
        }
    }

    #[gpui::test]
    fn a_remote_tab_is_shown_but_never_saved(cx: &mut TestAppContext) {
        let (workspace, cx) = with_remote_tab(cx);
        workspace.read_with(&cx, |ws, cx| {
            assert_eq!(ws.spaces[0].tabs.len(), 1);
            let pane = &ws.panes[&ws.focused_pane().unwrap()];
            assert_eq!(pane.title.as_ref(), "agent · studio");
            assert!(ws.snapshot(cx).workspaces[0].tabs.is_empty());
        });
    }

    #[gpui::test]
    fn conversation_only_refuses_local_screens(cx: &mut TestAppContext) {
        use super::super::PaletteAction;
        use gentle_core::commands::Screen;
        use gpui_kit::component::WindowExt as _;

        let (workspace, mut cx) = with_remote_tab(cx);
        cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                let pane = ws.focused_pane();
                // A missing Tower factory would also produce a notification. Install an
                // inert one so reaching it would open a pane, never a service.
                let mut factories = PaneFactories::get(cx);
                factories.tower = factories.terminal.clone();
                cx.set_global(factories);
                for action in [
                    PaletteAction::Screen(Screen::Changes),
                    PaletteAction::Screen(Screen::Tower),
                    PaletteAction::Memory,
                ] {
                    let before = window.notifications(cx).len();
                    ws.run_palette_action(action, window, cx);
                    assert!(ws.overlay.is_none());
                    assert_eq!(ws.focused_pane(), pane);
                    assert_eq!(window.notifications(cx).len(), before + 1);
                }
                // Its past conversations are its machine's: the sessions
                // screen opens, and never on this computer's files.
                for action in [
                    PaletteAction::Screen(Screen::Resume),
                    PaletteAction::Sessions,
                ] {
                    let before = window.notifications(cx).len();
                    ws.run_palette_action(action, window, cx);
                    let Some((super::super::Overlay::Sessions(view), _)) = &ws.overlay else {
                        panic!("the sessions screen");
                    };
                    assert!(!view.read(cx).on_this_computers_files());
                    assert_eq!(window.notifications(cx).len(), before);
                    ws.close_overlay(window, cx);
                }
                // A window command in a terminal uses its cwd, not the fallback agent.
                let cwd = ws.root().join("terminal-folder");
                ws.open_tab(PaneKind::Terminal, cwd.clone(), None, None, window, cx);
                let count = ws.panes.len();
                ws.run_palette_action(PaletteAction::Screen(Screen::Tower), window, cx);
                assert_eq!(ws.panes.len(), count + 1);
                assert_eq!(ws.panes[&ws.focused_pane().unwrap()].cwd, cwd);
            });
        });
    }

    #[gpui::test]
    fn conversation_only_refuses_events_from_the_issuing_tab(cx: &mut TestAppContext) {
        use crate::features::session::SessionEvent;
        use gentle_core::commands::Screen;
        use gpui_kit::component::WindowExt as _;

        let (workspace, mut cx) = with_remote_tab(cx);
        cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                let issuer = ws.focused_pane().unwrap();
                let remote = ws.active_session().unwrap();
                ws.open_tab(PaneKind::Terminal, ws.root(), None, None, window, cx);
                let focused = ws.focused_pane();
                assert_ne!(focused, Some(issuer));
                let count = ws.panes.len();
                for event in [
                    SessionEvent::OpenFile {
                        path: ws.root().join("fixture.rs"),
                        line: None,
                    },
                    SessionEvent::OpenWeb("https://example.invalid".into()),
                    SessionEvent::OpenMemory(Default::default()),
                    SessionEvent::OpenScreen(Screen::Changes),
                    SessionEvent::OpenScreen(Screen::Tower),
                ] {
                    let before = window.notifications(cx).len();
                    ws.on_session_event(issuer, &remote, &event, window, cx);
                    assert_eq!(window.notifications(cx).len(), before + 1);
                    assert!(ws.overlay.is_none());
                    assert_eq!(ws.panes.len(), count);
                    assert_eq!(ws.focused_pane(), focused);
                }
                // `/resume` from the remote tab shows that tab and lists its
                // machine's conversations.
                let before = window.notifications(cx).len();
                let resume = SessionEvent::OpenScreen(Screen::Resume);
                ws.on_session_event(issuer, &remote, &resume, window, cx);
                assert_eq!(window.notifications(cx).len(), before);
                assert!(matches!(
                    ws.overlay,
                    Some((super::super::Overlay::Sessions(_), _))
                ));
                assert_eq!(ws.focused_pane(), Some(issuer));
                assert_eq!(ws.panes.len(), count);
            });
        });
    }

    #[gpui::test]
    fn conversation_only_tower_uses_the_issuing_machine(cx: &mut TestAppContext) {
        use crate::features::session::{InertTestBackend, SessionEvent};
        use gentle_core::commands::Screen;

        if isolated(
            "features::workspace::view::tests::conversation_only_tower_uses_the_issuing_machine",
        ) {
            return;
        }
        let (workspace, mut cx) = with_remote_tab(cx);
        cx.update(|window, cx| {
            cx.set_global(InertTestBackend(Default::default()));
            let mut factories = PaneFactories::get(cx);
            factories.tower = Some(Rc::new(|_, _, cx| PaneItem {
                kind: PaneKind::Tower,
                view: cx.new(|_| Invisible).into(),
                focus: cx.focus_handle(),
                title: Rc::new(|_| "Tower".into()),
                unsaved: None,
            }));
            cx.set_global(factories);
            workspace.update(cx, |ws, cx| {
                let remote = ws.focused_pane().unwrap();
                let cwd = ws
                    .root()
                    .join(format!("local-tower-{}", std::process::id()));
                std::fs::create_dir(&cwd).unwrap();
                ws.open_tab(PaneKind::Agent, cwd.clone(), None, None, window, cx);
                let issuer = ws.focused_pane().unwrap();
                let local = ws.active_session().unwrap();
                ws.reveal_pane(remote, window, cx);
                ws.on_session_event(
                    issuer,
                    &local,
                    &SessionEvent::OpenScreen(Screen::Tower),
                    window,
                    cx,
                );
                let pane = &ws.panes[&ws.focused_pane().unwrap()];
                assert_eq!(pane.item.kind, PaneKind::Tower);
                assert_eq!(pane.cwd, cwd);
                std::fs::remove_dir(cwd).unwrap();
            });
        });
    }

    #[gpui::test]
    fn relay_terminal_files_panel_notice_preserves_action_refusals(cx: &mut TestAppContext) {
        use gpui_kit::component::WindowExt as _;

        let (workspace, mut cx) = with_remote_tab(cx);
        let session = workspace.read_with(&cx, |ws, _| ws.active_session().unwrap());
        cx.update(|window, cx| {
            let tree = cx.new(|cx| {
                crate::features::files::FileTreeView::new(std::env::temp_dir(), window, cx)
            });
            workspace.update(cx, |ws, cx| {
                ws.sidebar = Some(tree.clone());
                ws.sync_sidebar_cwd(cx);
            });
            assert_eq!(
                tree.read(cx).unavailable(),
                Some(crate::features::remote::conversation_only("studio").as_str())
            );
        });
        // Each says why instead of opening: a terminal, a page, a file.
        let shown = |cx: &mut gpui_kit::VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, cx| window.notifications(cx).len())
        };
        let panes = workspace.read_with(&cx, |ws, _| ws.panes.len());
        let before = shown(&mut cx);
        cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                ws.on_new_terminal_tab(&super::super::NewTerminalTab, window, cx)
            })
        });
        assert_eq!(shown(&mut cx), before + 1, "Terminal");
        cx.update(|_, cx| {
            session.update(cx, |_, cx| {
                cx.emit(crate::features::session::SessionEvent::OpenWeb(
                    "http://localhost:3000".into(),
                ))
            })
        });
        assert_eq!(shown(&mut cx), before + 2, "Browser");
        cx.update(|_, cx| {
            session.update(cx, |_, cx| {
                cx.emit(crate::features::session::SessionEvent::OpenFile {
                    path: "/srv/app/main.rs".into(),
                    line: None,
                })
            })
        });
        assert_eq!(shown(&mut cx), before + 3, "a file of the conversation");
        workspace.read_with(&cx, |ws, _| {
            assert_eq!(ws.panes.len(), panes, "nothing opened");
            assert!(ws.stages.is_empty(), "no browser card");
        });
    }

    fn agent_window(
        cx: &mut TestAppContext,
    ) -> (
        gpui_kit::Entity<Workspace>,
        gpui_kit::VisualTestContext,
        gpui_kit::Entity<crate::features::session::SessionView>,
        super::super::PaneId,
    ) {
        let (workspace, mut cx) = workspace_window(cx);
        let (session, pane) = cx.update(|window, cx| {
            cx.set_reduce_motion(true);
            cx.set_global(crate::features::session::InertTestBackend(
                Default::default(),
            ));
            window.activate_window();
            workspace.update(cx, |ws, cx| {
                ws.open_agent_tab(ws.root(), window, cx);
                let pane = ws.focused_pane().unwrap();
                (ws.active_session().unwrap(), pane)
            })
        });
        cx.run_until_parked();
        (workspace, cx, session, pane)
    }

    fn question_while_typing(cx: &mut TestAppContext, split: bool) {
        use gpui_kit::component::WindowExt as _;

        let (workspace, mut wcx, session, pane) = agent_window(cx);
        let typing = wcx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                if split {
                    ws.split(super::super::SplitAxis::Horizontal, None, false, window, cx);
                } else {
                    ws.open_agent_tab(ws.root(), window, cx);
                }
                ws.focus_active(window, cx);
                ws.active_session().unwrap()
            })
        });
        wcx.run_until_parked();
        let composer = typing.update(&mut wcx, |view, cx| {
            view.enable_test_composer(cx);
            view.composer()
        });
        wcx.run_until_parked();
        wcx.simulate_input("before");
        assert_eq!(
            composer.read_with(&wcx, |c, _| c.value().to_string()),
            "before"
        );
        let before = wcx.update(|window, cx| window.notifications(cx).len());
        session.update_in(&mut wcx, |view, window, cx| {
            view.receive_ui(
                pi_rpc::UiRequest {
                    id: "question".into(),
                    timeout: None,
                    method: if split {
                        pi_rpc::UiMethod::Editor {
                            title: "Edit".into(),
                            prefill: Some("draft".into()),
                        }
                    } else {
                        pick(&["First", "Second"])
                    },
                },
                window,
                cx,
            );
        });
        wcx.run_until_parked();
        wcx.update(|window, cx| {
            assert_eq!(
                (
                    composer.read(cx).focus_handle(cx).is_focused(window),
                    window.notifications(cx).len(),
                ),
                (true, before + 1),
                "the composer keeps focus and one toast appears"
            );
        });
        wcx.simulate_input(" after");
        assert_eq!(
            composer.read_with(&wcx, |c, _| c.value().to_string()),
            "before after"
        );
        let toast = wcx.update(|window, cx| window.notifications(cx).last().unwrap().clone());
        click_toast(cx, toast);
        wcx.run_until_parked();
        assert_eq!(
            workspace.read_with(&wcx, |ws, _| ws.focused_pane()),
            Some(pane)
        );
        if split {
            wcx.simulate_input("!");
            assert_eq!(session.read_with(&wcx, |s, cx| s.dialog_text(cx)), "!draft");
        } else {
            wcx.simulate_keystrokes("down enter");
            assert!(!session.read_with(&wcx, |s, _| s.needs_you()));
        }
    }

    #[gpui::test]
    fn hidden_question_while_typing(cx: &mut TestAppContext) {
        question_while_typing(cx, false);
    }

    #[gpui::test]
    fn split_question_while_typing(cx: &mut TestAppContext) {
        question_while_typing(cx, true);
    }

    /// Two agent tabs: the first gets `method` from its backend while the
    /// second is shown and holds the keyboard. Returns the first's session
    /// and pane.
    fn question_in_the_background(
        cx: &mut TestAppContext,
        method: pi_rpc::UiMethod,
        typed: &str,
    ) -> (
        gpui_kit::Entity<Workspace>,
        gpui_kit::VisualTestContext,
        gpui_kit::Entity<crate::features::session::SessionView>,
        super::super::PaneId,
    ) {
        let (workspace, mut cx, session, pane) = agent_window(cx);
        session.update_in(&mut cx, |view, window, cx| {
            view.receive_ui(
                pi_rpc::UiRequest {
                    id: "question".into(),
                    timeout: None,
                    method,
                },
                window,
                cx,
            )
        });
        cx.run_until_parked();
        if !typed.is_empty() {
            cx.simulate_input(typed);
        }
        cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                ws.open_agent_tab(ws.root(), window, cx);
                ws.focus_active(window, cx);
            })
        });
        cx.run_until_parked();
        (workspace, cx, session, pane)
    }

    fn pick(options: &[&str]) -> pi_rpc::UiMethod {
        pi_rpc::UiMethod::Select {
            title: "Pick one".into(),
            options: options.iter().map(|s| (*s).into()).collect(),
        }
    }

    /// #873: a question waiting in a background tab has the keyboard once
    /// `reveal` shows its tab, so ↓ and Enter answer it without a click.
    fn keys_answer_after(
        cx: &mut TestAppContext,
        reveal: fn(
            &mut Workspace,
            super::super::PaneId,
            &mut gpui_kit::Window,
            &mut gpui_kit::Context<Workspace>,
        ),
    ) {
        let (workspace, mut cx, session, pane) =
            question_in_the_background(cx, pick(&["First", "Second"]), "");
        cx.update(|window, cx| workspace.update(cx, |ws, cx| reveal(ws, pane, window, cx)));
        cx.run_until_parked();
        cx.simulate_keystrokes("down");
        assert_eq!(
            session.read_with(&cx, |s, _| (s.needs_you(), s.dialog_choice())),
            (true, 1),
            "↓ moved the cursor to Second"
        );
        cx.simulate_keystrokes("enter");
        assert!(
            !session.read_with(&cx, |s, _| s.needs_you()),
            "Enter answered the question"
        );
    }

    /// A waiting confirm takes its keys too: y answers it.
    #[gpui::test]
    fn a_notice_hands_the_keyboard_to_a_waiting_confirm(cx: &mut TestAppContext) {
        let confirm = pi_rpc::UiMethod::Confirm {
            title: "Go on?".into(),
            message: String::new(),
        };
        let (workspace, mut cx, session, pane) = question_in_the_background(cx, confirm, "");
        cx.update(|window, cx| workspace.update(cx, |ws, cx| ws.reveal_pane(pane, window, cx)));
        cx.run_until_parked();
        cx.simulate_keystrokes("y");
        assert!(
            !session.read_with(&cx, |s, _| s.needs_you()),
            "y answered the confirm"
        );
    }

    #[gpui::test]
    fn a_notice_hands_the_keyboard_to_a_waiting_question(cx: &mut TestAppContext) {
        keys_answer_after(cx, |ws, pane, window, cx| ws.reveal_pane(pane, window, cx));
    }

    #[gpui::test]
    fn a_tab_click_hands_the_keyboard_to_a_waiting_question(cx: &mut TestAppContext) {
        keys_answer_after(cx, |ws, _, window, cx| ws.activate(0, window, cx));
    }

    #[gpui::test]
    fn the_next_tab_keys_hand_the_keyboard_to_a_waiting_question(cx: &mut TestAppContext) {
        keys_answer_after(cx, |ws, _, window, cx| ws.step_drawn(true, window, cx));
    }

    /// A waiting input keeps what was typed in it when its tab comes back,
    /// and takes the next keys.
    #[gpui::test]
    fn revealing_a_waiting_input_keeps_its_text(cx: &mut TestAppContext) {
        let input = pi_rpc::UiMethod::Input {
            title: "Name".into(),
            placeholder: None,
        };
        let (workspace, mut cx, session, pane) = question_in_the_background(cx, input, "abc");
        cx.update(|window, cx| workspace.update(cx, |ws, cx| ws.reveal_pane(pane, window, cx)));
        cx.run_until_parked();
        cx.simulate_input("d");
        assert_eq!(session.read_with(&cx, |s, cx| s.dialog_text(cx)), "abcd");
    }

    /// The same for an editor, whose text starts as the backend's prefill.
    #[gpui::test]
    fn revealing_a_waiting_editor_keeps_its_text(cx: &mut TestAppContext) {
        let editor = pi_rpc::UiMethod::Editor {
            title: "Edit".into(),
            prefill: Some("draft".into()),
        };
        let (workspace, mut cx, session, pane) = question_in_the_background(cx, editor, " one");
        cx.update(|window, cx| workspace.update(cx, |ws, cx| ws.reveal_pane(pane, window, cx)));
        cx.run_until_parked();
        cx.simulate_input("!");
        // The prefill leaves the cursor at its start, so " one" went before
        // it; "!" lands right after it, where the cursor was left.
        assert_eq!(
            session.read_with(&cx, |s, cx| s.dialog_text(cx)),
            " one!draft"
        );
    }

    /// Focus composer (⌘L) asks for the prompt, so it goes there even while
    /// a question waits; the question keeps waiting.
    #[gpui::test]
    fn focus_composer_reaches_the_prompt_past_a_waiting_question(cx: &mut TestAppContext) {
        let (workspace, mut cx, session, pane) =
            question_in_the_background(cx, pick(&["First", "Second"]), "");
        cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                ws.reveal_pane(pane, window, cx);
                ws.on_focus_composer(&super::super::FocusComposer, window, cx);
                assert!(ws.panes[&pane].item.focus.is_focused(window));
            })
        });
        assert!(
            session.read_with(&cx, |s, _| s.needs_you()),
            "the question still waits"
        );
    }

    /// An agent with nothing waiting still hands the keyboard to its prompt.
    #[gpui::test]
    fn revealing_an_agent_without_a_question_focuses_its_prompt(cx: &mut TestAppContext) {
        let (workspace, mut cx) = workspace_window(cx);
        let (prompt, pane) = cx.update(|window, cx| {
            cx.set_global(crate::features::session::InertTestBackend(
                Default::default(),
            ));
            window.activate_window();
            workspace.update(cx, |ws, cx| {
                ws.open_agent_tab(ws.root(), window, cx);
                let pane = ws.focused_pane().unwrap();
                let prompt = ws.panes[&pane].item.focus.clone();
                ws.open_agent_tab(ws.root(), window, cx);
                ws.focus_active(window, cx);
                (prompt, pane)
            })
        });
        cx.update(|window, cx| {
            assert!(!prompt.is_focused(window));
            workspace.update(cx, |ws, cx| ws.reveal_pane(pane, window, cx));
            assert!(prompt.is_focused(window));
        });
    }

    /// What a screen reader gets from the window's chrome: every control it
    /// can act on takes a click (GPUI offers one only to an element that
    /// listens for clicks, so a menu opened on mouse down had none), and
    /// every group of tabs has a name.
    #[gpui::test]
    fn every_control_takes_a_screen_readers_click_and_every_tab_list_is_named(
        cx: &mut TestAppContext,
    ) {
        let (workspace, mut cx) = workspace_window(cx);
        workspace.update(&mut cx, |ws, cx| {
            ws.sidebar_visible = true;
            cx.notify();
        });
        cx.simulate_accessibility_activation();
        cx.run_until_parked();
        let tree: serde_json::Value = cx
            .update(|window, _| window.debug_a11y_tree_json())
            .and_then(|json| serde_json::from_str(&json).ok())
            .expect("an accessibility tree");
        let mut controls = 0;
        let mut problems = Vec::new();
        for node in tree["nodes"].as_object().expect("nodes").values() {
            let aria = &node["aria"];
            let role = aria["role"].as_str().unwrap_or_default();
            let what = || format!("{role} {} ({})", aria["label"], node["element_id"]);
            // The Kit's minimize, maximize and close. On Windows the system
            // runs them as the caption's own buttons (`window_control_area`),
            // so GPUI has no click to offer there.
            let caption = cfg!(windows)
                && matches!(
                    node["element_id"].as_str(),
                    Some(
                        r#"Name("minimize")"#
                            | r#"Name("maximize")"#
                            | r#"Name("restore")"#
                            | r#"Name("close")"#
                    )
                );
            match role {
                "Button" | "Tab" | "ListBoxOption" | "TreeItem" | "CheckBox" | "Switch"
                | "Link"
                    if !caption =>
                {
                    controls += 1;
                    let clicks = aria["on_action"]
                        .as_array()
                        .is_some_and(|actions| actions.iter().any(|action| action == "Click"));
                    if !clicks {
                        problems.push(format!("no click: {}", what()));
                    }
                }
                "TabList" if aria["label"].as_str().is_none_or(str::is_empty) => {
                    problems.push(format!("unnamed: {}", what()));
                }
                _ => {}
            }
        }
        assert!(controls > 10, "only {controls} controls in the tree");
        assert!(problems.is_empty(), "{problems:#?}");
    }
}
