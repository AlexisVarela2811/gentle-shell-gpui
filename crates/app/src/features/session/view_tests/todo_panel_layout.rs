//! The task Panel decides between its column, floating in the Reading
//! column's margin and the island from the room the pane has. That
//! decision must settle once the room is known (#681) and follow the room
//! when the pane around it changes, as the notifications panel narrows it
//! (#1383).

use std::time::Duration;

use gentle_core::chat_width::ChatWidth;
use gentle_core::todo_view::{self, PANEL_MIN_REST, PANEL_W, TodoStyle};
use gpui_kit::{AppContext as _, Entity, TestAppContext, VisualTestContext, px};

use super::super::SessionView;
use super::SizedSession;

/// A tab `width` px wide with one open task, its motion on: the Panel's
/// entrance plays as it does in the app.
fn sized_tab(
    cx: &mut TestAppContext,
    width: f32,
) -> (Entity<SizedSession>, &mut VisualTestContext) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        cx.set_reduce_motion(false);
    });
    let (root, cx) = cx.add_window_view(|window, cx| {
        let session = cx.new(|cx| {
            let mut view = SessionView::new(std::env::temp_dir(), None, window, cx, false);
            view.backend.started = true;
            view.apply_todo(
                vec![gentle_core::tools::TodoTask {
                    title: "A task".into(),
                    status: "pending".into(),
                    note: None,
                }],
                cx,
            );
            view
        });
        SizedSession { session, width }
    });
    cx.update(|_, cx| super::super::chat_width::set_test_width(ChatWidth::Reading, cx));
    (root, cx)
}

/// Deliver display frames 100 ms apart until nothing asks for another; a
/// layout that keeps redrawing itself fails.
fn settle(cx: &mut VisualTestContext) {
    for _ in 0..12 {
        cx.executor().advance_clock(Duration::from_millis(100));
        let asked = cx.update(|window, cx| window.simulate_next_frame(cx));
        cx.run_until_parked();
        if asked == 0 {
            return;
        }
    }
    panic!("the tab kept asking for frames: its layout never settled");
}

/// The tab, settled at `width`, shows the Panel the way that width calls
/// for, inside the tab.
fn assert_panel_fits(cx: &mut VisualTestContext, width: f32) {
    let pane = cx
        .debug_bounds(super::super::view::DROP_TARGET)
        .expect("the conversation");
    let panel = cx.debug_bounds("todo-panel");
    if width - PANEL_W < PANEL_MIN_REST {
        assert_eq!(panel, None, "at {width} the list is the island");
        assert_eq!(pane.size.width, px(width), "no column at {width}");
        return;
    }
    let panel = panel.unwrap_or_else(|| panic!("at {width} the Panel shows"));
    assert!(
        panel.left() >= px(0.) && panel.right() <= px(width),
        "at {width} the Panel stays inside the tab: {panel:?}"
    );
    if todo_view::panel_floats(width, ChatWidth::Reading) {
        assert!(
            panel.right() <= pane.right() && panel.left() < pane.right(),
            "at {width} the Panel floats over the conversation: {panel:?} {pane:?}"
        );
    } else {
        assert!(
            panel.left() >= pane.right(),
            "at {width} the Panel is a column beside the conversation: {panel:?} {pane:?}"
        );
        assert!(
            pane.size.width >= px(PANEL_MIN_REST),
            "the column leaves the conversation its room: {pane:?}"
        );
    }
}

/// #681: switching from the line to the Panel where the column just fits
/// beside the conversation settles on the column: its entrance must not
/// change the room it takes and flip the list back to the island.
#[gpui::test]
fn switching_to_the_panel_settles(cx: &mut TestAppContext) {
    let width = PANEL_MIN_REST + PANEL_W + 8.;
    let (_root, cx) = sized_tab(cx, width);
    cx.update(|_, cx| super::super::todo_style::set_test_style(TodoStyle::Line, cx));
    settle(cx);
    cx.update(|_, cx| super::super::todo_style::set_test_style(TodoStyle::Panel, cx));
    settle(cx);
    assert_panel_fits(cx, width);
}

/// #1383: when the pane around the tab narrows or widens, the Panel follows
/// the room the tab has now, not the room it had: no column left where it
/// no longer fits, none drawn past the tab's edge.
#[gpui::test]
fn the_panel_follows_the_room_the_pane_has(cx: &mut TestAppContext) {
    let (root, cx) = sized_tab(cx, 1000.);
    cx.update(|_, cx| super::super::todo_style::set_test_style(TodoStyle::Panel, cx));
    settle(cx);
    assert_panel_fits(cx, 1000.);
    for width in [600., 1000., 250., 1800., 1000.] {
        root.update(cx, |root, cx| {
            root.width = width;
            cx.notify();
        });
        cx.run_until_parked();
        settle(cx);
        assert_panel_fits(cx, width);
    }
}

/// S50: the island covers no text while it is folded: in a pane of any
/// width, at the start of a conversation and in the middle of it.
#[gpui::test]
fn the_folded_island_covers_no_text(cx: &mut TestAppContext) {
    use gpui_kit::{ListOffset, Pixels};
    use serde_json::json;

    let (root, cx) = sized_tab(cx, 1000.);
    let session = root.read_with(cx, |root, _| root.session.clone());
    session.update(cx, |view, cx| {
        let line = "a first line with no break in it that runs the whole width of its row ";
        let said = |role: &str| json!({"role": role, "content": [{"type": "text", "text": line.repeat(6)}]});
        let messages: Vec<_> = (0..12).flat_map(|_| [said("user"), said("assistant")]).collect();
        view.transcript.load_messages(&messages);
        cx.notify();
    });
    cx.update(|_, cx| super::super::todo_style::set_test_style(TodoStyle::Island, cx));
    let mut beside = 0;
    for chat in ChatWidth::ALL {
        cx.update(|_, cx| super::super::chat_width::set_test_width(chat, cx));
        for width in [360., 540., 700., 799., 800., 940., 1200., 1300., 1600.] {
            cx.simulate_resize(gpui_kit::size(px(width), px(700.)));
            root.update(cx, |root, cx| {
                root.width = width;
                cx.notify();
            });
            settle(cx);
            for row in [0, 1, 2, 7, 12] {
                let state = session.read_with(cx, |view, _| view.list.state());
                state.scroll_to(ListOffset {
                    item_ix: row,
                    offset_in_item: px(if row > 1 { 30. } else { 0. }),
                });
                session.update(cx, |_, cx| cx.notify());
                settle(cx);
                let what = format!("{chat:?} at {width}, row {row}");
                let pill = cx.debug_bounds("todo-island").expect("the pill");
                let rows = state.viewport_bounds();
                if pill.bottom() <= rows.top() {
                    continue;
                }
                // Beside the messages: none of them reaches it.
                beside += 1;
                let mut seen = 0;
                for ix in (0..24).step_by(2) {
                    let text = cx.debug_bounds(format!("user-text-{ix}").leak());
                    let Some(text) = text.filter(|text| text.size.width > Pixels::ZERO) else {
                        continue;
                    };
                    seen += 1;
                    assert!(
                        text.right() <= pill.left(),
                        "{what}: {text:?} under {pill:?}"
                    );
                }
                assert!(seen > 0, "{what}: no message was drawn");
            }
        }
    }
    assert!(
        beside > 0,
        "a wide pane has room for it beside the messages"
    );
}

/// The line style is untouched by the Panel's room: no column, the
/// conversation keeps the tab's width, and nothing keeps redrawing.
#[gpui::test]
fn the_line_style_keeps_the_whole_pane(cx: &mut TestAppContext) {
    let (root, cx) = sized_tab(cx, 780.);
    cx.update(|_, cx| super::super::todo_style::set_test_style(TodoStyle::Line, cx));
    for width in [780., 1000., 600.] {
        root.update(cx, |root, cx| {
            root.width = width;
            cx.notify();
        });
        cx.run_until_parked();
        settle(cx);
        assert_eq!(cx.debug_bounds("todo-panel"), None);
        let pane = cx
            .debug_bounds(super::super::view::DROP_TARGET)
            .expect("the conversation");
        assert_eq!(pane.size.width, px(width));
    }
}
