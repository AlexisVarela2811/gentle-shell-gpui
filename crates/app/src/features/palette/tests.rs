//! The palette in a headless window: its footer at any interface size.

use std::path::PathBuf;

// Not a glob: GPUI exports a `test` attribute that would shadow `#[test]`.
use gpui_kit::{Bounds, Entity, Pixels, TestAppContext, VisualTestContext, px, size};

use super::{Category, PaletteAction, PaletteInput, PaletteView, TabRow};
use crate::features::workspaces::TabLayout;

/// A temporary folder, removed when dropped.
struct Temp(PathBuf);

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn open(cx: &mut TestAppContext, root: PathBuf) -> (Entity<PaletteView>, &mut VisualTestContext) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        cx.set_reduce_motion(true);
    });
    let input = PaletteInput {
        tabs: ["Build", "Notes", "Build"]
            .into_iter()
            .zip(["alpha", "alpha", "beta"])
            .enumerate()
            .map(|(ix, (title, workspace))| TabRow {
                id: ix + 10,
                title: title.into(),
                workspace: workspace.into(),
                icon: gpui_kit::assets::IconName::Bot,
                current: ix == 0,
                detached: None,
            })
            .collect(),
        commands: Vec::new(),
        workspaces: Vec::new(),
        recent: Vec::new(),
        root,
        category: Category::Commands,
        tab_layout: TabLayout::Horizontal,
        agents: Vec::new(),
        browser_card: None,
    };
    cx.add_window_view(|window, cx| PaletteView::new(input, window, cx))
}

fn bounds(selector: &'static str, cx: &mut VisualTestContext) -> Bounds<Pixels> {
    cx.debug_bounds(selector)
        .unwrap_or_else(|| panic!("{selector} is not drawn"))
}

fn inside(inner: Bounds<Pixels>, outer: Bounds<Pixels>) -> bool {
    inner.left() >= outer.left()
        && inner.right() <= outer.right()
        && inner.top() >= outer.top()
        && inner.bottom() <= outer.bottom()
}

#[gpui_kit::test]
fn the_footer_keeps_close_in_the_window_at_any_zoom(cx: &mut TestAppContext) {
    let root = std::env::temp_dir().join(format!("gs-palette-footer-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let root = Temp(root);
    let (view, cx) = open(cx, root.0.clone());

    // `rem` px per rem (16 is 100 %, 24 is 150 %) in a window `width` px wide.
    for (rem, width) in [
        (24., 1920.),
        (24., 800.),
        (16., 560.),
        (16., 1920.),
        (12.8, 1920.),
    ] {
        cx.simulate_resize(size(px(width), px(900.)));
        cx.update(|window, _| window.set_rem_size(px(rem)));
        view.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        let at = format!("{rem} px rem, {width} px window");
        let close = bounds("palette-esc", cx);
        assert!(
            close.left() >= px(0.) && close.right() <= px(width),
            "esc close clipped at {at}"
        );
        // Every other hint shows whole or not at all (dropped off the row).
        let hints = bounds("palette-hints", cx);
        assert!(
            close.left() >= hints.right(),
            "esc close over the hints at {at}"
        );
        let run = bounds("palette-run", cx);
        assert!(
            inside(run, hints) || run.top() >= hints.bottom(),
            "palette-run cut at {at}"
        );
    }
}

/// Tabs are listed only in their category; a query matches the title or the
/// workspace, and same-titled tabs keep their own ids.
#[gpui_kit::test]
fn tabs_are_found_by_title_or_workspace(cx: &mut TestAppContext) {
    let root = std::env::temp_dir().join(format!("gs-palette-tabs-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let root = Temp(root);
    let (view, cx) = open(cx, root.0.clone());
    let found = |query: &str, cx: &mut VisualTestContext| -> Vec<usize> {
        view.update_in(cx, |this, window, cx| {
            this.query
                .update(cx, |state, cx| state.set_value(query, window, cx));
            this.refresh_rows(cx);
            this.rows
                .iter()
                .filter_map(|row| match row.action {
                    PaletteAction::GoToTab(id) => Some(id),
                    _ => None,
                })
                .collect()
        })
    };
    assert!(found("", cx).is_empty(), "not among the commands");
    view.update_in(cx, |this, window, cx| {
        this.set_category(Category::Tabs, window, cx)
    });
    assert_eq!(found("", cx), [10, 11, 12]);
    assert_eq!(found("build", cx), [10, 12]);
    assert_eq!(found("beta", cx), [12]);
    assert_eq!(found("beta build", cx), [12]);
    assert!(found("zzz", cx).is_empty());
}

/// Every category can be reached by the pointer, whatever the size.
#[gpui_kit::test]
fn the_categories_stay_in_the_window_at_any_zoom(cx: &mut TestAppContext) {
    let root = std::env::temp_dir().join(format!("gs-palette-cats-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let root = Temp(root);
    let (view, cx) = open(cx, root.0.clone());
    for (rem, width) in [(12.8, 400.), (16., 400.), (24., 560.), (24., 1920.)] {
        cx.simulate_resize(size(px(width), px(900.)));
        cx.update(|window, _| window.set_rem_size(px(rem)));
        view.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        for label in [
            "palette-cat-All",
            "palette-cat-Tabs",
            "palette-cat-Branches",
        ] {
            let chip = bounds(label, cx);
            assert!(
                chip.left() >= px(0.) && chip.right() <= px(width),
                "{label} clipped at {rem} px rem, {width} px window"
            );
        }
    }
}
