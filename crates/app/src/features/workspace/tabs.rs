//! Tab lookup, inline tab rename and reordering tabs by dragging.

use super::*;

impl Workspace {
    pub(super) fn alloc_id(&mut self) -> usize {
        self.next_id += 1;
        self.next_id
    }

    /// The tab on screen: none in an empty workspace, nor while the Command
    /// center shows in its place.
    pub(super) fn tab(&self) -> Option<&Tab> {
        if self.home.is_some() {
            return None;
        }
        let space = self.space()?;
        space.tabs.get(space.active)
    }

    /// Open the inline name field on tab `index` when its focused pane is an
    /// agent; terminal and file tabs keep their titles.
    pub(super) fn start_tab_rename(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(pane) = self
            .space()
            .and_then(|space| space.tabs.get(index))
            .and_then(|t| t.state.focused())
        else {
            return;
        };
        if self.panes.get(&pane).is_none_or(|p| p.session.is_none()) {
            return;
        }
        self.finish_tab_rename(false, window, cx);
        let title = self.pane_title(pane).to_string();
        let len = title.len();
        let input = cx.new(|cx| InputState::new(window, cx).default_value(title));
        let subscription = cx.subscribe_in(
            &input,
            window,
            |this, _, event: &InputEvent, window, cx| match event {
                // Enter commits, and so does clicking away (like the file tree).
                InputEvent::PressEnter { .. } | InputEvent::Blur => {
                    this.finish_tab_rename(true, window, cx)
                }
                _ => {}
            },
        );
        input.update(cx, |state, cx| {
            state.focus(window, cx);
            state.set_selected_range(0..len, cx);
        });
        self.renaming = Some(TabRename {
            pane,
            input,
            _subscription: subscription,
        });
        cx.notify();
    }

    pub(super) fn cancel_tab_rename(
        &mut self,
        _: &Escape,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.finish_tab_rename(false, window, cx);
    }

    /// Close the tab's name field; with `commit`, a changed non-empty name
    /// becomes the session's name (RPC `set_session_name`).
    pub(super) fn finish_tab_rename(
        &mut self,
        commit: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(rename) = self.renaming.take() else {
            return;
        };
        let focused = rename.input.focus_handle(cx).is_focused(window);
        let name = rename.input.read(cx).value().trim().to_string();
        cx.notify();
        let Some(pane) = self.panes.get(&rename.pane) else {
            return;
        };
        // Enter and Escape hand the keyboard back to the agent, or to what
        // is on screen when the agent isn't; a click elsewhere keeps its new
        // focus.
        if focused {
            if self
                .tab()
                .is_some_and(|tab| tab.state.contains(&rename.pane))
            {
                pane.item.focus.focus(window, cx);
            } else {
                self.focus_active(window, cx);
            }
        }
        if commit
            && !name.is_empty()
            && name != pane.title
            && let Some(session) = pane.session.clone()
        {
            session.update(cx, |s, cx| s.rename(name, cx));
        }
    }

    pub(super) fn tab_mut(&mut self) -> Option<&mut Tab> {
        if self.home.is_some() {
            return None;
        }
        let space = self.space_mut()?;
        space.tabs.get_mut(space.active)
    }

    /// Tab `tab_id` dropped on the tab at `to`: it takes that place, the
    /// tabs between shift over, and the shown tab stays shown.
    pub(super) fn move_tab(&mut self, tab_id: usize, to: usize, cx: &mut Context<Self>) {
        let Some(space) = self.space_mut() else {
            return;
        };
        let Some(from) = space.tabs.iter().position(|t| t.id == tab_id) else {
            return;
        };
        if from == to || to >= space.tabs.len() {
            return;
        }
        // Pinned tabs form a separate group in both horizontal and vertical layouts.
        if space.tabs[from].pinned != space.tabs[to].pinned {
            return;
        }
        let shown = space.tabs.get(space.active).map(|t| t.id);
        let tab = space.tabs.remove(from);
        space.tabs.insert(to, tab);
        if let Some(shown) = shown {
            space.active = space.tabs.iter().position(|t| t.id == shown).unwrap_or(0);
        }
        self.schedule_save(cx);
        cx.notify();
    }

    /// Which tabs of the shown workspace are agent tabs: their focused pane
    /// is an agent, built or not (what the sidebar marks a tab by).
    pub(super) fn agent_tabs(&self) -> Vec<bool> {
        self.space()
            .map_or_else(Vec::new, |space| self.agent_tabs_in(space))
    }

    /// The same of any workspace.
    pub(super) fn agent_tabs_in(&self, space: &Space) -> Vec<bool> {
        space
            .tabs
            .iter()
            .map(|tab| {
                let kind = match tab.focused() {
                    Some(id) => self.panes.get(&id).map(|pane| pane.item.kind),
                    None => tab.state.saved_focused().map(|saved| saved.kind),
                };
                kind == Some(PaneKind::Agent)
            })
            .collect()
    }

    /// Next / previous agent tab of the shown workspace, skipping terminals,
    /// files and canvases, wrapping around; nothing changes without another
    /// agent tab.
    pub(super) fn step_agent(
        &mut self,
        forward: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(active) = self.space().map(|space| space.active) else {
            return;
        };
        // In the order the tabs are drawn.
        let order = self.tab_display_order(self.current, cx);
        let agents = self.agent_tabs();
        let drawn: Vec<bool> = order.iter().map(|&i| agents[i]).collect();
        let Some(at) = order.iter().position(|&i| i == active) else {
            return;
        };
        if let Some(step) = gentle_core::workspaces::step(&drawn, at, forward) {
            self.reveal_shown_tab();
            self.activate(order[step], window, cx);
        }
    }

    pub(super) fn focused_pane(&self) -> Option<PaneId> {
        self.tab().and_then(|t| t.focused())
    }
}
