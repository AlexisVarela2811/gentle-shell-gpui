//! Move a stage's existing view between card and tree, never its page data.
use super::*;
use crate::features::browser::BrowserPanel;

impl Workspace {
    pub(super) fn promote_browser(
        &mut self,
        panel: &Entity<BrowserPanel>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if panel.read(cx).pane().is_some() {
            return;
        }
        let item = BrowserPanel::pane_item(panel, cx);
        let pane = self.register_built_pane(item, self.active_cwd(cx), None, cx);
        panel.update(cx, |panel, cx| panel.set_pane(Some(pane), cx));
        let target = self.tab().and_then(|tab| {
            let focus = tab.focused()?;
            let (mut width, height) = self.pane_area(window);
            let (measured, _) = self.browser_dock_room.get();
            if measured > 0. {
                width = measured;
            }
            let scale = f32::from(window.rem_size()) / 16.;
            let mut leaves = Vec::new();
            leaf_sizes(
                tab.built_tree()?,
                width / scale,
                height / scale,
                &mut leaves,
            );
            let (_, w, h) = leaves.into_iter().find(|(id, ..)| *id == focus)?;
            Some((focus, tile_axis(w, h)?))
        });
        if let Some((focused, axis)) = target {
            self.split_built_pane(focused, pane, axis, false, window, cx);
        } else {
            self.push_pane_tab(pane, window, cx);
        }
        self.tile_stages(window, cx);
    }

    /// Take the leaf out of its actual tab (not necessarily the shown one).
    /// Removing its last leaf removes the tab, not the workspace or the stage.
    pub(super) fn detach_browser(
        &mut self,
        panel: &Entity<BrowserPanel>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(pane) = panel.read(cx).pane() else {
            return;
        };
        panel.update(cx, |p, cx| p.set_pane(None, cx));
        let Some((space, index)) = self.pane_location(pane) else {
            return;
        };
        let shown =
            self.home.is_none() && self.current == space && self.spaces[space].active == index;
        let emptied = !self.spaces[space].tabs[index].state.remove_pane(&pane);
        if emptied {
            self.spaces[space].tabs.remove(index);
            tab_panel::after_removal(&mut self.spaces[space], index);
            self.prune_tab_selection(cx);
        }
        self.panes.remove(&pane);
        if shown {
            if emptied && !self.spaces[space].tabs.is_empty() {
                self.activate(self.spaces[space].active, window, cx);
            } else {
                self.focus_active(window, cx);
            }
        }
        self.schedule_save(cx);
        cx.notify();
    }
}
