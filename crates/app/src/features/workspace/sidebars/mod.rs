//! The left sidebar for vertical tabs: every workspace a group that opens
//! in place with its tabs (`accordion`), built from the shared pieces in
//! `parts`. It acts through the same operations as the horizontal strip.

use super::all_sessions::saved_needs_you;
use super::badge::Mark;
use super::tab_panel::TabMenu;
use super::*;
use crate::shared::button::ActionButton;
use crate::shared::language;
use gentle_core::workspaces::{ProjectSection, project_sections};

mod accordion;
mod bots;
mod compact;
mod keys;
mod machine_spaces;
mod machines;
pub(super) mod parts;

pub use keys::bind_keys;
pub(super) use keys::{TabList, TabListKind};
pub(super) use machine_spaces::MachineSpaces;

/// One tab as the sidebar draws it.
#[derive(Clone)]
pub(super) struct TabEntry {
    /// Its workspace's index.
    pub space: usize,
    /// Its index among its workspace's tabs.
    pub index: usize,
    /// The tab's id.
    pub id: usize,
    /// The focused pane of a built tab; `None` while it is unbuilt.
    pub pane: Option<PaneId>,
    pub title: SharedString,
    pub kind: PaneKind,
    /// Active, in the shown workspace: the tab on screen.
    pub shown: bool,
    pub pinned: bool,
    pub running: bool,
    pub needs_you: bool,
    /// A run ended in a pane nobody has seen since (issue #586).
    pub done_unseen: bool,
    /// The server of one of its agents, this machine's or another's, lists it
    /// as stopped, failing.
    pub failed: bool,
    /// One of the tab's server sessions is listed asleep.
    pub asleep: bool,
    /// Panes tiled in the tab.
    pub panes: usize,
    /// Its agent's task list (drawn while Progress on tab is on).
    pub todo: Option<crate::features::session::TodoBrief>,
}

impl TabEntry {
    /// The kind icon carries the tab's state, like the horizontal strip:
    /// amber when an agent needs you, the accent while one works, red when it
    /// failed, success when a run ended unseen, faint while it sleeps (calm,
    /// never a warning).
    pub fn tone(&self) -> Hsla {
        if self.needs_you {
            ui::warning()
        } else if self.running {
            ui::accent()
        } else if self.failed {
            ui::danger()
        } else if self.done_unseen {
            ui::success()
        } else if self.asleep {
            ui::faint()
        } else if self.shown {
            ui::fg()
        } else {
            ui::muted()
        }
    }

    /// The expanded navigator's inline loading, attention or failure
    /// indicator.
    pub fn status_dot(&self, reduce_motion: bool) -> Option<Div> {
        use gentle_core::tab_attention::{RowStatus, row_status};
        match row_status(self.needs_you, self.running, self.failed, self.done_unseen) {
            Some(RowStatus::Failed) => Some(failed_agent_status()),
            Some(RowStatus::Tab(_)) => expanded_agent_status(
                self.running,
                self.needs_you,
                self.done_unseen,
                reduce_motion,
            ),
            None => self.asleep.then(asleep_agent_status),
        }
    }

    pub fn tooltip(&self, cx: &App) -> SharedString {
        if self.panes > 1 {
            format!(
                "{} · {} {}",
                self.title,
                self.panes,
                language::text(cx, "workspace.tabs.panes")
            )
            .into()
        } else {
            self.title.clone()
        }
    }
}

/// Keep the loading indicator in the same slot as the attention dot:
/// needs you > running > finished unseen (issue #586).
/// No perimeter animation in expanded rows.
fn expanded_agent_status(
    running: bool,
    needs_you: bool,
    done_unseen: bool,
    reduce_motion: bool,
) -> Option<Div> {
    let status = gentle_core::tab_attention::tab_status(needs_you, running, done_unseen)?;
    let slot = h_flex()
        .flex_none()
        .size(rems(12. / 16.))
        .items_center()
        .justify_center();
    Some(match status {
        gentle_core::tab_attention::TabStatus::NeedsYou => {
            slot.child(div().size(rems(6. / 16.)).rounded_full().bg(ui::warning()))
        }
        gentle_core::tab_attention::TabStatus::DoneUnseen => slot
            .debug_selector(|| "agent-status-done".into())
            .child(div().size(rems(6. / 16.)).rounded_full().bg(ui::success())),
        gentle_core::tab_attention::TabStatus::Running if reduce_motion => slot.child(
            Icon::new(IconName::Loader)
                .xsmall()
                .text_color(ui::accent_icon()),
        ),
        gentle_core::tab_attention::TabStatus::Running => slot.child(ui::spinner(
            gpui_kit::component::Size::XSmall,
            ui::accent_icon(),
        )),
    })
}

/// A faint moon in the same slot: the session sleeps, with no agent of its
/// own until the person uses it.
pub(super) fn asleep_agent_status() -> Div {
    h_flex()
        .flex_none()
        .size(rems(12. / 16.))
        .items_center()
        .justify_center()
        .child(Icon::new(IconName::Moon).xsmall().text_color(ui::faint()))
}

/// A red dot in the same slot: the agent stopped, failing.
fn failed_agent_status() -> Div {
    h_flex()
        .flex_none()
        .size(rems(12. / 16.))
        .items_center()
        .justify_center()
        .child(div().size(rems(6. / 16.)).rounded_full().bg(ui::danger()))
}

/// What another machine's session row shows in the same slot: `tone`, as
/// its server lists it, and over a quiet or sleeping one the run its open
/// tab finished unseen ([`Workspace::finished_unseen`]).
fn session_status(
    tone: Option<gentle_core::remote_machines::Tone>,
    finished: bool,
    reduce_motion: bool,
) -> Option<Div> {
    use gentle_core::remote_machines::Tone;
    if finished && matches!(tone, None | Some(Tone::Asleep | Tone::Quiet)) {
        return expanded_agent_status(false, false, true, reduce_motion);
    }
    tone_status(tone, reduce_motion)
}

/// What a session's `tone`, or that of the folded row over several
/// ([`gentle_core::remote_machines::folder_tone`]), shows in the same slot.
fn tone_status(
    tone: Option<gentle_core::remote_machines::Tone>,
    reduce_motion: bool,
) -> Option<Div> {
    use gentle_core::remote_machines::Tone;
    match tone? {
        Tone::Working => expanded_agent_status(true, false, false, reduce_motion),
        Tone::Waiting => expanded_agent_status(false, true, false, reduce_motion),
        Tone::Error => Some(failed_agent_status()),
        Tone::Asleep => Some(asleep_agent_status()),
        Tone::Quiet => None,
    }
}

/// The words for what [`tone_status`] draws, for a screen reader.
fn tone_text(tone: gentle_core::remote_machines::Tone, cx: &App) -> Option<String> {
    use gentle_core::remote_machines::Tone;
    let key = match tone {
        Tone::Working => "workspace.sidebar.entry.working",
        Tone::Waiting => "workspace.sidebar.entry.needs_you",
        Tone::Error => "workspace.sidebar.entry.failed",
        Tone::Asleep => "workspace.sidebar.entry.asleep",
        Tone::Quiet => return None,
    };
    Some(language::text(cx, key))
}

/// A row over several sessions of another machine, described for a screen
/// reader: its folder's `path`, which tells two of one name apart, and
/// while folded the state its indicator shows (`tone`).
fn folder_description(
    path: &str,
    tone: Option<gentle_core::remote_machines::Tone>,
    cx: &App,
) -> SharedString {
    match tone.and_then(|tone| tone_text(tone, cx)) {
        Some(state) => format!("{path} · {state}").into(),
        None => path.to_owned().into(),
    }
}

/// One workspace as the sidebar draws it.
pub(super) struct SpaceEntry {
    pub index: usize,
    pub name: SharedString,
    pub mark: Mark,
    pub current: bool,
    pub activity: Activity,
    pub tabs: usize,
}

impl SpaceEntry {
    /// The workspace switcher's dot: amber when an agent needs you, the
    /// accent while one works, success when a run ended unseen.
    pub fn dot(&self, cx: &App) -> Option<(Hsla, String)> {
        if self.activity.needs_you > 0 {
            Some((
                ui::warning(),
                language::text(cx, "workspace.sidebar.entry.needs_you"),
            ))
        } else if self.activity.working > 0 {
            Some((
                ui::accent(),
                language::text(cx, "workspace.sidebar.entry.working"),
            ))
        } else if self.activity.done > 0 {
            Some((
                ui::success(),
                language::text(cx, "workspace.sidebar.entry.done"),
            ))
        } else {
            None
        }
    }

    /// Name, tab count and activity, for a tooltip.
    pub fn tooltip(&self, cx: &App) -> SharedString {
        let tabs = format!(
            "{} {}",
            self.tabs,
            language::text(
                cx,
                if self.tabs == 1 {
                    "workspace.tabs.one"
                } else {
                    "workspace.tabs.other"
                }
            )
        );
        match self.dot(cx) {
            Some((_, what)) => format!("{} · {tabs} · {what}", self.name),
            None => format!("{} · {tabs}", self.name),
        }
        .into()
    }
}

/// The navigator's name for a pane kind.
pub(super) fn pane_kind_name(kind: PaneKind, cx: &App) -> String {
    let key = match kind {
        PaneKind::Agent => "workspace.pane_kind.agent",
        PaneKind::Terminal => "workspace.pane_kind.terminal",
        PaneKind::File => "workspace.pane_kind.file",
        PaneKind::History => "workspace.pane_kind.git",
        PaneKind::Canvas => "workspace.pane_kind.canvas",
        PaneKind::Tower => "workspace.pane_kind.tower",
        PaneKind::Browser => "workspace.pane_kind.browser",
    };
    language::text(cx, key)
}

/// What a tab not built yet shows: the name it had, its file, or its kind
/// and folder.
pub(super) fn saved_title(pane: &SavedPane, cx: &App) -> SharedString {
    let name = |path: &Path| {
        path.file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.display().to_string())
    };
    if let Some(title) = &pane.title {
        return title.clone().into();
    }
    if let Some(path) = &pane.path {
        return name(path).into();
    }
    format!("{} · {}", pane_kind_name(pane.kind, cx), name(&pane.cwd)).into()
}

impl Workspace {
    /// The left sidebar's content.
    pub(super) fn render_tab_sidebar(&self, compact: bool, cx: &mut Context<Self>) -> AnyElement {
        // Compact here is the effective one (also when the window is too
        // narrow), which the scroll anchor needs to pick the right list.
        self.tab_list.rail_shown.set(compact);
        if compact {
            self.render_compact_sidebar(self.sidebar_compact, cx)
        } else {
            self.render_accordion_sidebar(cx)
        }
    }

    /// Whether workspace `index` is the selection. While a machine is
    /// selected, or the Command center shows, none is: there is one.
    pub(super) fn workspace_selected(&self, index: usize) -> bool {
        index == self.current && self.selected_machine.is_none() && self.home.is_none()
    }

    /// The workspaces as the sidebar lists them.
    pub(super) fn sidebar_spaces(&self, cx: &App) -> Vec<SpaceEntry> {
        self.spaces
            .iter()
            .enumerate()
            .map(|(index, space)| SpaceEntry {
                index,
                name: space.name.clone().into(),
                mark: Mark::of(space),
                current: self.workspace_selected(index),
                activity: self.space_activity(space, cx),
                tabs: space
                    .tabs
                    .iter()
                    .filter(|tab| self.tab_machine(&tab.state, cx).is_none())
                    .count(),
            })
            .collect()
    }

    fn sidebar_project_sections(&self) -> Vec<ProjectSection<'_>> {
        project_sections(
            self.spaces
                .iter()
                .map(|space| space.project_group.as_deref()),
        )
    }

    fn toggle_sidebar_project(&mut self, name: &str, cx: &mut Context<Self>) {
        if self
            .collapsed_project_groups
            .iter()
            .any(|entry| entry == name)
        {
            self.collapsed_project_groups.retain(|entry| entry != name);
        } else {
            self.collapsed_project_groups.push(name.to_string());
        }
        self.schedule_save(cx);
        cx.notify();
    }

    /// A project group's header: chevron, its badge or logo, name and
    /// activity (seen even folded). A click folds it; right-click or the menu
    /// button opens the group's menu; the plus opens a folder into it;
    /// dropping a workspace on it adds that workspace.
    fn project_group_row(
        &self,
        name: &str,
        members: &[usize],
        spaces: &[SpaceEntry],
        expanded: bool,
        compact: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let title: SharedString = name.to_string().into();
        let hover: SharedString = format!("sidebar-project-{title}").into();
        let working = members.iter().any(|&i| spaces[i].activity.working > 0);
        let needs_you = members.iter().any(|&i| spaces[i].activity.needs_you > 0);
        let done = members.iter().any(|&i| spaces[i].activity.done > 0);
        // A folded group shows the current workspace's highlight for it.
        let holds_current = !expanded && members.iter().any(|&i| spaces[i].current);
        let mark = Mark::group(name, self.project_group_style(name));
        let renaming = self.renaming_group(name);
        let add_tooltip: SharedString = language::text(cx, "workspace.group.new_workspace").into();
        let menu_tooltip: SharedString = language::text(cx, "workspace.group.menu").into();
        let action = |id: &'static str, icon: IconName, tooltip: SharedString| {
            h_flex()
                .id(SharedString::from(format!("{id}-{title}")))
                .flex_none()
                .size(rems(22. / 16.))
                .justify_center()
                .rounded_md()
                .cursor_pointer()
                .invisible()
                .group_hover(hover.clone(), |s| s.visible())
                .hover(|d| d.bg(ui::surface_hover()))
                .child(Icon::new(icon).xsmall().text_color(ui::muted()))
                .tooltip(move |window, cx| ui::tooltip(tooltip.clone()).build(window, cx))
        };
        let (menu_name, add_name, drop_name, toggle_name, right_name) = (
            title.clone(),
            title.clone(),
            title.clone(),
            title.clone(),
            title.clone(),
        );
        h_flex()
            .id(hover.clone())
            .group(hover.clone())
            .relative()
            .flex_none()
            .rounded_md()
            .h(rems(26. / 16.))
            .gap_1p5()
            .when(compact, |d| d.w(rems(28. / 16.)).justify_center())
            .when(!compact, |d| d.w_full().min_w_0().pl(rems(4. / 16.)).pr_2())
            .cursor_pointer()
            .when(holds_current, |d| d.bg(ui::raised()))
            .hover(|d| d.bg(ui::surface_hover()))
            .when(!self.popups_open(), |d| {
                let title = title.clone();
                d.tooltip(move |window, cx| Tooltip::new(title.clone()).build(window, cx))
            })
            .on_click(cx.listener(move |this, _, _, cx| {
                this.toggle_sidebar_project(toggle_name.as_ref(), cx);
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    this.open_project_menu(right_name.to_string(), event.position, window, cx);
                }),
            )
            // Padded like a workspace row's chevron, so both line up.
            .when(!compact, |d| {
                d.child(
                    h_flex().flex_none().px_1().child(
                        Icon::new(if expanded {
                            IconName::ChevronDown
                        } else {
                            IconName::ChevronRight
                        })
                        .xsmall()
                        .text_color(ui::faint()),
                    ),
                )
            })
            .child(super::badge::workspace_avatar(&mark))
            .when(!compact, |d| {
                d.map(|d| {
                    if renaming {
                        d.child(self.group_rename_input(cx))
                    } else {
                        d.child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(rems(ui::SIDEBAR_TEXT_SIZE / 16.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(ui::fg())
                                .child(title.clone()),
                        )
                    }
                })
            })
            .children(
                expanded_agent_status(working, needs_you, done, cx.reduce_motion()).map(|dot| {
                    if compact {
                        dot.absolute().top(px(-2.)).right(px(-2.))
                    } else {
                        dot
                    }
                }),
            )
            .when(!compact, |d| {
                d.child(
                    action("project-add", IconName::Plus, add_tooltip.clone())
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.add_workspace_to_group(add_name.to_string(), window, cx);
                        })),
                )
                .child(
                    action("project-menu", IconName::Ellipsis, menu_tooltip.clone()).on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                            cx.stop_propagation();
                            this.open_project_menu(
                                menu_name.to_string(),
                                event.position,
                                window,
                                cx,
                            );
                        }),
                    ),
                )
            })
            // The rail has no room for the field: it floats beside the tile.
            .when(compact && renaming, |d| {
                d.child(
                    deferred(
                        anchored().snap_to_window_with_margin(px(8.)).child(
                            h_flex()
                                .occlude()
                                .ml(rems(32. / 16.))
                                .w(rems(180. / 16.))
                                .p_1()
                                .rounded_md()
                                .bg(ui::popover_bg())
                                .border_1()
                                .border_color(ui::border())
                                .child(self.group_rename_input(cx)),
                        ),
                    )
                    .with_priority(1),
                )
            })
            .drag_over::<WorkspaceDrag>(|style, _, _, _| style.bg(ui::petal().opacity(0.18)))
            .on_drop(cx.listener(move |this, drag: &WorkspaceDrag, window, cx| {
                this.drop_workspace_on_group(drag.index, drop_name.as_ref(), window, cx);
            }))
            .into_any_element()
    }

    /// The other machine (its key) whose session a tab follows: such a tab
    /// lists under that machine, not under its workspace. One following this
    /// computer by another of its addresses stays under its workspace.
    pub(in super::super) fn tab_machine(&self, state: &TabState, cx: &App) -> Option<String> {
        let TabState::Built { focused, .. } = state else {
            return None;
        };
        let session = self.panes.get(focused)?.session.as_ref()?.read(cx);
        let at = session.remote_session()?;
        (!crate::features::remote::is_this_computer(&at.machine, cx)).then(|| at.machine.clone())
    }

    /// Whether open pane `id` shows a run finished unseen.
    fn finished_unseen(&self, id: Option<PaneId>) -> bool {
        id.and_then(|id| self.pane_status(id))
            == Some(gentle_core::tab_attention::TabStatus::DoneUnseen)
    }

    /// The tabs of workspace `index`: built ones with their panes' titles and
    /// state, unbuilt ones from what was saved (no live pane; idle, unless
    /// their server lists them waiting for the user, or failed). Tabs
    /// following another machine's session list under that machine.
    /// They come in the order they are drawn ([`tab_order`]).
    pub(super) fn sidebar_tabs(&self, index: usize, cx: &App) -> Vec<TabEntry> {
        let Some(space) = self.spaces.get(index) else {
            return Vec::new();
        };
        let current = self.workspace_selected(index);
        let mut entries: Vec<Option<TabEntry>> = space
            .tabs
            .iter()
            .enumerate()
            .map(|(i, tab)| {
                let shown = current && i == space.active;
                match &tab.state {
                    TabState::Unbuilt(saved) => {
                        let focused = tab.state.saved_focused();
                        TabEntry {
                            space: index,
                            index: i,
                            id: tab.id,
                            pane: None,
                            title: focused
                                .map(|pane| saved_title(pane, cx))
                                .unwrap_or_default(),
                            kind: focused.map_or(PaneKind::Agent, |p| p.kind),
                            shown,
                            pinned: tab.pinned,
                            running: false,
                            needs_you: saved
                                .layout
                                .leaves()
                                .iter()
                                .any(|pane| saved_needs_you(pane, cx)),
                            done_unseen: false,
                            failed: self.tab_failed(tab, cx),
                            asleep: self.tab_asleep(tab, cx),
                            panes: saved.layout.len(),
                            todo: None,
                        }
                    }
                    TabState::Built { tree, focused, .. } => {
                        let leaves = tree.leaves();
                        TabEntry {
                            space: index,
                            index: i,
                            id: tab.id,
                            pane: Some(*focused),
                            title: self.pane_title(*focused),
                            kind: self
                                .panes
                                .get(focused)
                                .map_or(PaneKind::Agent, |p| p.item.kind),
                            shown,
                            pinned: tab.pinned,
                            running: self.tab_running(tab),
                            needs_you: leaves
                                .iter()
                                .any(|pane| self.panes.get(pane).is_some_and(|p| p.needs_you)),
                            done_unseen: leaves
                                .iter()
                                .any(|pane| self.panes.get(pane).is_some_and(|p| p.done_unseen)),
                            failed: self.tab_failed(tab, cx),
                            asleep: self.tab_asleep(tab, cx),
                            panes: leaves.len(),
                            todo: self.tab_todo(tab),
                        }
                    }
                }
            })
            .map(Some)
            .collect();
        // Another machine's tabs list under it, not here; `entries` stays
        // indexed by tab, as the display order reads it.
        for (entry, tab) in entries.iter_mut().zip(&space.tabs) {
            if self.tab_machine(&tab.state, cx).is_some() {
                *entry = None;
            }
        }
        self.tab_display_order(index, cx)
            .into_iter()
            .filter_map(|i| entries.get_mut(i)?.take())
            .collect()
    }

    /// The expanded Workspaces rows. Palette and rail navigation keep every
    /// terminal tab because neither lists the open terminals under Machines.
    fn accordion_tabs(&self, index: usize, cx: &App) -> Vec<TabEntry> {
        let mut tabs = self.visible_tabs(index, cx);
        tabs.retain(|tab| {
            !self.tab_lists_under_machine(&self.spaces[index].tabs[tab.index].state, cx)
        });
        tabs
    }

    /// Which of workspace `index`'s tabs (by position) the sidebar draws as
    /// rows: the rail, those not under another machine; the Accordion,
    /// also only those the search leaves and Machines doesn't hold.
    pub(super) fn sidebar_listed(&self, index: usize, cx: &App) -> Vec<bool> {
        let rows = if self.tab_list.rail_shown.get() {
            self.sidebar_tabs(index, cx)
        } else {
            self.accordion_tabs(index, cx)
        };
        let mut listed = vec![false; self.spaces.get(index).map_or(0, |s| s.tabs.len())];
        for row in rows {
            if let Some(slot) = listed.get_mut(row.index) {
                *slot = true;
            }
        }
        listed
    }

    /// A click on a tab of any workspace: switch there first, then show it;
    /// a double-click on one of the shown workspace renames it. Modifier
    /// clicks in the shown workspace update the multi-selection instead.
    pub(super) fn open_sidebar_tab(
        &mut self,
        space: usize,
        index: usize,
        event: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if space != self.current {
            // Make the clicked tab the target's active one first, so only it
            // is built when the workspace opens.
            if let Some(target) = self.spaces.get_mut(space)
                && index < target.tabs.len()
            {
                target.active = index;
            }
            self.switch_workspace(space, window, cx);
        } else {
            // Ranges follow the tabs the search leaves visible.
            let tabs = if self.tab_list.rail_shown.get() {
                self.visible_tabs(space, cx)
            } else {
                self.accordion_tabs(space, cx)
            };
            let visible: Vec<usize> = tabs.into_iter().map(|t| t.id).collect();
            self.on_tab_click(index, event, Some(visible), window, cx);
        }
    }

    /// Whether the Accordion shows workspace `index`'s tabs.
    pub(super) fn sidebar_space_open(&self, index: usize) -> bool {
        self.spaces
            .get(index)
            .is_some_and(|space| space.sidebar_expanded)
    }

    pub(super) fn toggle_sidebar_space(&mut self, index: usize, cx: &mut Context<Self>) {
        let open = !self.sidebar_space_open(index);
        if let Some(space) = self.spaces.get_mut(index) {
            space.sidebar_expanded = open;
            self.schedule_save(cx);
            cx.notify();
        }
    }

    /// What a tab row does: a click opens the tab, and a tab of
    /// the shown workspace drags to reorder and has the tab menu on a
    /// right-click. Add it after the row's children.
    pub(super) fn tab_row_behavior(
        &self,
        row: Stateful<Div>,
        tab: &TabEntry,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (space, index, id) = (tab.space, tab.index, tab.id);
        let row = row
            .role(Role::Tab)
            .aria_label(tab.title.clone())
            .aria_selected(tab.shown)
            .debug_selector(|| format!("sidebar-tab-{space}-{index}"))
            .cursor_pointer()
            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                this.open_sidebar_tab(space, index, event, window, cx)
            }));
        let tabs = &self.spaces[space].tabs;
        let actions = TabMenu {
            space,
            id,
            can_rename: tab.kind == PaneKind::Agent && tab.pane.is_some() && space == self.current,
            pinned: tab.pinned,
            // Looked up when the menu opens (`drawn_tab_moves`), not for
            // every row drawn.
            can_up: false,
            can_down: false,
            compact: false,
            on_server: self.tab_runs_on_server(&tabs[index], cx),
        };
        // The menu works on any tab, built or not, in any workspace: it only
        // reorders, pins or closes. Dragging reorders within the shown one.
        let row = row.on_mouse_down(
            MouseButton::Right,
            cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                cx.stop_propagation();
                let (can_up, can_down) = this.drawn_tab_moves(space, id, cx);
                let actions = TabMenu {
                    can_up,
                    can_down,
                    ..actions
                };
                this.open_tab_menu(actions, event.position, window, cx);
            }),
        );
        let row = row.on_drag(
            TabDrag {
                tab: id,
                title: tab.title.clone(),
            },
            |drag, _, _, cx| cx.new(|_| DragChip(drag.title.clone())),
        );
        if space == self.current {
            row.drag_over::<TabDrag>(|style, _, _, _| style.bg(ui::petal().opacity(0.18)))
                .on_drop(cx.listener(move |this, drag: &TabDrag, _, cx| {
                    this.move_tab(drag.tab, index, cx);
                }))
                .drag_over::<PaneDrag>(|style, _, _, _| style.bg(ui::petal().opacity(0.18)))
                .on_drop(cx.listener(move |this, drag: &PaneDrag, window, cx| {
                    this.drop_pane_on_tab_list(drag.pane, index, window, cx);
                }))
                .test_support()
                .into_any_element()
        } else {
            row.test_support().into_any_element()
        }
    }

    /// A tab's title, or the rename field while it is being renamed.
    pub(super) fn tab_title(
        &self,
        tab: &TabEntry,
        size: f32,
        color: Hsla,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if let Some(rename) = self
            .renaming
            .as_ref()
            .filter(|r| tab.space == self.current && Some(r.pane) == tab.pane)
        {
            return div()
                .flex_1()
                .min_w_0()
                .h(rems(20. / 16.))
                .px_1()
                .rounded_md()
                .bg(ui::well())
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_action(cx.listener(Self::cancel_tab_rename))
                .child(Input::new(&rename.input).appearance(false).xsmall())
                .into_any_element();
        }
        div()
            .flex_1()
            .min_w_0()
            .overflow_hidden()
            .text_ellipsis()
            .whitespace_nowrap()
            .text_size(rems(size / 16.))
            .text_color(color)
            .child(tab.title.clone())
            .into_any_element()
    }

    /// A tab's kind icon in its state's tone.
    pub(super) fn tab_icon(tab: &TabEntry) -> Icon {
        let color = if tab.running && !tab.needs_you {
            ui::accent_icon()
        } else {
            tab.tone()
        };
        Icon::new(tab.kind.icon()).small().text_color(color)
    }

    /// A New workspace button: the workspace switcher, like Search
    /// workspaces, its tooltip with the switcher's shortcut.
    pub(super) fn new_workspace_button(
        id: &'static str,
        icon: IconName,
        cx: &mut Context<Self>,
    ) -> ActionButton {
        ActionButton::new(id)
            .ghost()
            .xsmall()
            .icon(Icon::new(icon))
            .action_tooltip(
                language::text(cx, "workspace.menu.new_workspace"),
                &OpenWorkspaces,
                None,
                cx,
            )
            .on_click(cx.listener(|this, _, window, cx| this.open_workspace_switcher(window, cx)))
    }

    /// Open the workspace switcher, where workspaces are made and removed.
    pub(super) fn open_workspace_switcher(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_palette(Category::Workspaces, window, cx);
    }

    /// New agent and new terminal, at the foot of the sidebar.
    pub(super) fn new_tab_tiles(
        &self,
        (agent, terminal): (&'static str, &'static str),
        cx: &mut Context<Self>,
    ) -> Div {
        h_flex()
            .flex_none()
            .p_2()
            .gap_1p5()
            .child(Self::new_tab_tile(
                agent,
                IconName::Bot,
                language::text(cx, "workspace.pane_kind.agent").into(),
                ui::with_action_keys(
                    &language::text(cx, "workspace.menu.new_agent_tab"),
                    &NewTab,
                    None,
                    cx,
                ),
                cx.listener(|this, _, window, cx| this.on_new_tab(&NewTab, window, cx)),
            ))
            .child(Self::new_tab_tile(
                terminal,
                IconName::SquareTerminal,
                language::text(cx, "workspace.pane_kind.terminal").into(),
                ui::with_action_keys(
                    &language::text(cx, "workspace.menu.new_terminal_tab"),
                    &NewTerminalTab,
                    None,
                    cx,
                ),
                cx.listener(|this, _, window, cx| {
                    this.on_new_terminal_tab(&NewTerminalTab, window, cx)
                }),
            ))
    }
}
