//! The footer of pending edits in a panel at its narrowest: the count,
//! Discard and Send stay whole, and what surrounds them yields.

use gentle_core::genui::Snapshot;
use gpui_kit::{
    AnyView, AppContext as _, Bounds, Context, Entity, IntoElement, Modifiers, ParentElement as _,
    Pixels, Render, Styled as _, TestAppContext, VisualTestContext, Window, div, px,
};
use serde_json::{Value, json};

use super::super::diagram::{DiagramView, SendState};
use super::super::panel::PanelView;
use super::panels::{bounds, click};
use crate::shared::language;

/// A surface in the pinned panel at 300 px: its hairline and padding out.
const NARROWEST: f32 = 283.;
const SCALES: [f32; 4] = [0.8, 1., 1.1, 1.5];
const ERROR: &str = "The agent changed this board meanwhile, so nothing was applied";

struct Host {
    view: AnyView,
    width: f32,
}

impl Render for Host {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .child(div().w(px(self.width)).h(px(700.)).child(self.view.clone()))
    }
}

fn snapshot(kind: &str, spec: Value) -> Snapshot {
    Snapshot {
        id: format!("ui-{kind}"),
        version: 1,
        kind: kind.into(),
        title: format!("Test {kind}"),
        spec,
        closed: false,
    }
}

fn open<V: Render>(
    cx: &mut TestAppContext,
    build: impl FnOnce(&mut Context<V>) -> V,
) -> (Entity<Host>, Entity<V>, &mut VisualTestContext) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        cx.set_reduce_motion(true);
    });
    let mut built = None;
    let (host, cx) = cx.add_window_view(|_, cx| {
        let view = cx.new(build);
        built = Some(view.clone());
        Host {
            view: view.into(),
            width: 900.,
        }
    });
    cx.simulate_resize(gpui_kit::size(px(1400.), px(900.)));
    (host, built.unwrap(), cx)
}

/// Draw the surface `width` px wide at 100 %, at `scale`, in `code`.
fn draw(host: &Entity<Host>, cx: &mut VisualTestContext, width: f32, scale: f32, code: &str) {
    cx.update(|window, cx| {
        window.set_rem_size(px(16. * scale));
        language::set_language(code, cx);
        host.update(cx, |host, cx| {
            host.width = width * scale;
            cx.notify();
        });
        window.refresh();
    });
    cx.run_until_parked();
}

/// The count, Discard and Send one after the other, inside the card.
fn assert_whole(cx: &mut VisualTestContext, width: f32, names: [&'static str; 3], what: &str) {
    let parts: [Bounds<Pixels>; 3] = names.map(|name| bounds(cx, name));
    let mut left = px(0.);
    for (name, part) in names.iter().zip(&parts) {
        assert!(
            part.left() >= left && part.size.width > px(10.),
            "{what}: {name} at {part:?}, after {left:?}"
        );
        left = part.right();
    }
    assert!(
        left <= px(width - 1.),
        "{what}: {} ends at {left:?} of {width}",
        names[2]
    );
}

const PANEL: [&str; 3] = [
    "genui-pending-count",
    "genui-panel-discard",
    "genui-panel-send",
];
const DIAGRAM: [&str; 3] = ["genui-pending-count", "genui-discard", "genui-send"];

/// A checklist with twelve edits.
fn edited(cx: &mut TestAppContext) -> (Entity<Host>, Entity<PanelView>, &mut VisualTestContext) {
    let items: Vec<Value> = (0..12)
        .map(|i| json!({"id": format!("i{i}"), "label": format!("Item {i}")}))
        .collect();
    let snapshot = snapshot("checklist", json!({"items": items}));
    let (host, view, cx) = open(cx, |cx| PanelView::new(&snapshot, cx));
    for i in 0..12 {
        let check: &'static str = format!("genui-item-check-i{i}").leak();
        click(cx, check);
    }
    (host, view, cx)
}

#[gpui::test]
fn a_panels_actions_are_whole_at_its_narrowest(cx: &mut TestAppContext) {
    let (host, view, cx) = edited(cx);
    for code in ["en", "es"] {
        for scale in SCALES {
            let failed = SendState::Failed(ERROR.into());
            for (state, send) in [("idle", SendState::Idle), ("error", failed)] {
                view.update(cx, |view, cx| {
                    view.send = send;
                    cx.notify();
                });
                draw(&host, cx, NARROWEST, scale, code);
                let what = format!("{code} {scale} {state}");
                assert_whole(cx, NARROWEST * scale, PANEL, &what);
                assert!(cx.debug_bounds("genui-panel-note").is_none(), "{what}");
                let error = cx.debug_bounds("genui-panel-send-error");
                assert_eq!(error.is_some(), state == "error", "{what}");
                if let Some(error) = error {
                    let send = bounds(cx, "genui-panel-discard");
                    assert!(error.size.width > px(20. * scale), "{what}: {error:?}");
                    assert!(error.right() <= send.left(), "{what}: {error:?}");
                }
            }
            // Sending: the spinner takes the icon's place.
            click(cx, "genui-panel-send");
            assert!(view.read_with(cx, |view, _| matches!(view.send, SendState::Sending { .. })));
            assert_whole(
                cx,
                NARROWEST * scale,
                PANEL,
                &format!("{code} {scale} sending"),
            );
        }
    }
    view.update(cx, |view, cx| {
        view.send = SendState::Idle;
        cx.notify();
    });
    click(cx, "genui-panel-discard");
    assert!(
        cx.debug_bounds("genui-pending-count").is_none(),
        "discarded"
    );
}

/// The longest count and label: a review's.
#[gpui::test]
fn a_reviews_actions_are_whole_at_its_narrowest(cx: &mut TestAppContext) {
    let hunks: Vec<Value> = (0..14)
        .map(|i| {
            json!({"id": format!("h{i}"), "oldStart": 1 + i * 10, "newStart": 1 + i * 10,
                "lines": [format!("+line {i}")]})
        })
        .collect();
    let spec = json!({"files": [{"path": "a.rs", "hunks": hunks}]});
    let snapshot = snapshot("review", spec);
    let (host, view, cx) = open(cx, |cx| PanelView::new(&snapshot, cx));
    click(cx, "genui-review-accept-all");
    assert!(view.read_with(cx, |view, _| view.body.as_ref().unwrap().pending()) >= 10);
    for code in ["en", "es"] {
        for scale in SCALES {
            draw(&host, cx, NARROWEST, scale, code);
            assert_whole(cx, NARROWEST * scale, PANEL, &format!("{code} {scale}"));
        }
    }
}

#[gpui::test]
fn a_diagrams_actions_are_whole_at_its_narrowest(cx: &mut TestAppContext) {
    let snapshot = snapshot("diagram", json!({"nodes": [{"id": "a", "label": "A"}]}));
    let (host, view, cx) = open(cx, |cx| DiagramView::new(&snapshot, cx));
    for code in ["en", "es"] {
        for scale in SCALES {
            for (state, send) in [
                ("idle", SendState::Idle),
                ("error", SendState::Failed(ERROR.into())),
            ] {
                view.update(cx, |view, cx| {
                    view.pending = 12;
                    view.send = send;
                    cx.notify();
                });
                draw(&host, cx, NARROWEST, scale, code);
                let what = format!("{code} {scale} {state}");
                assert_whole(cx, NARROWEST * scale, DIAGRAM, &what);
                assert!(cx.debug_bounds("genui-add-note").is_none(), "{what}");
                if state == "error" {
                    let error = bounds(cx, "genui-send-error");
                    assert!(error.size.width > px(20. * scale), "{what}: {error:?}");
                }
            }
        }
    }
}

/// With room nothing yields, and what yielded comes back; a screen reader
/// hears the same names all along.
#[gpui::test]
fn the_note_and_the_labels_come_back_with_room(cx: &mut TestAppContext) {
    let (host, _view, cx) = edited(cx);
    cx.simulate_accessibility_activation();
    let labels = |cx: &mut VisualTestContext| {
        let tree: Value = cx
            .update(|window, _| window.debug_a11y_tree_json())
            .and_then(|json| serde_json::from_str(&json).ok())
            .expect("an accessibility tree");
        ["genui-panel-discard", "genui-panel-send"].map(|id| {
            let element = format!("Name(\"{id}\")");
            let nodes = tree["nodes"].as_object().unwrap();
            let node = nodes.values().find(|node| node["element_id"] == *element);
            node.expect(id)["aria"]["label"].clone()
        })
    };
    let mut wide = None;
    for width in [900., NARROWEST, 900.] {
        draw(&host, cx, width, 1., "es");
        assert_eq!(labels(cx), ["Descartar", "Enviar al agente"], "{width}");
        let note = cx.debug_bounds("genui-panel-note");
        assert_eq!(note.is_some(), width == 900., "{width}");
        if let Some(note) = note {
            let row = PANEL.map(|name| bounds(cx, name));
            assert!(row[1].size.width > px(40.), "Discard shows its label");
            // From padding to padding, 8 px apart, as with no narrow form.
            assert_eq!((row[0].left(), row[2].right()), (px(13.), px(887.)));
            assert_eq!(note.left() - row[0].right(), px(8.));
            assert_eq!(row[1].left() - note.right(), px(8.));
            assert_eq!(row[2].left() - row[1].right(), px(8.));
            assert_eq!(*wide.get_or_insert((note, row)), (note, row));
        }
    }
    // The note is written where it shows.
    let at = bounds(cx, "genui-panel-note").center();
    cx.simulate_click(at, Modifiers::none());
    cx.run_until_parked();
    assert!(cx.debug_bounds("genui-panel-note").is_none(), "a field now");
}
