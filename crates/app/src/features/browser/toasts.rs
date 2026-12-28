//! Where the toasts are, for the native pages on Linux and Windows (on macOS
//! toasts float over them). There a native view paints above everything GPUI
//! draws, so a page under a toast has to give way. The toast
//! library exposes no bounds, so each toast gets, as it is created, an
//! invisible element in its content slot that records where it was drawn:
//! every prepaint of a frame runs before its paint, where the pages are
//! placed. A toast that moves or goes away redraws only its own layer, so the
//! meter refreshes the window for the pages to follow.

use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::notification::Notification;
use gpui_kit::*;

/// A toast's window and its text column as last drawn; `None` until it is.
type Meter = (WindowId, Rc<Cell<Option<Bounds<Pixels>>>>);

#[derive(Default)]
struct Toasts(HashMap<EntityId, Meter>);

impl Global for Toasts {}

/// How far the area kept clear reaches past the card: its shadow and an
/// action button taller than the text.
const SLACK: f32 = 8.;

/// Meter every toast from its creation until it is released.
///
/// The meter takes the toast's content slot, which can't be read from
/// outside: a toast with content of its own would lose it. None has one.
pub(super) fn init(cx: &mut App) {
    cx.observe_new(|toast: &mut Notification, window, cx| {
        let Some(window) = window else { return };
        let column = Rc::new(Cell::new(None));
        let id = cx.entity_id();
        let home = window.window_handle().window_id();
        cx.default_global::<Toasts>()
            .0
            .insert(id, (home, column.clone()));
        cx.on_release(move |_, cx| {
            cx.default_global::<Toasts>().0.remove(&id);
            cx.refresh_windows();
        })
        .detach();
        let plain = std::mem::replace(toast, Notification::new());
        *toast = plain.content(move |_, _, _| {
            let column = column.clone();
            canvas(
                move |bounds, window, cx| {
                    // Drawn in another window too, its two places would
                    // refresh each other forever.
                    if window.window_handle().window_id() == home
                        && column.replace(Some(bounds)) != Some(bounds)
                    {
                        window.defer(cx, |window, _| window.refresh());
                    }
                },
                |_, _, _, _| {},
            )
            .absolute()
            .inset_0()
            .into_any_element()
        });
    })
    .detach();
}

/// The cards of the toasts drawn in `window` that reach over `page`.
pub(super) fn toasts_over(page: Bounds<Pixels>, window: &Window, cx: &App) -> Vec<Bounds<Pixels>> {
    let Some(toasts) = cx.try_global::<Toasts>() else {
        return Vec::new();
    };
    let id = window.window_handle().window_id();
    let mut over: Vec<_> = toasts
        .0
        .values()
        .filter(|(shown_in, _)| *shown_in == id)
        .filter_map(|(_, column)| column.get())
        .map(|column| card(column, window, cx))
        .filter(|card| card.intersects(&page))
        .collect();
    // A stable order, so an unmoved stack is the same placement.
    over.sort_by(|a, b| a.origin.y.as_f32().total_cmp(&b.origin.y.as_f32()));
    over
}

/// The card around a text column: the theme's width at its margin across,
/// and the card's padding and border above and below.
fn card(column: Bounds<Pixels>, window: &Window, cx: &App) -> Bounds<Pixels> {
    let settings = &cx.theme().notification;
    let visible = window.fully_visible_bounds();
    let width = settings.width;
    let left = match settings.placement {
        Anchor::TopLeft | Anchor::BottomLeft | Anchor::LeftCenter => {
            visible.left() + settings.margins.left
        }
        Anchor::TopRight | Anchor::BottomRight | Anchor::RightCenter => {
            visible.right() - settings.margins.right - width
        }
        Anchor::TopCenter | Anchor::BottomCenter => visible.center().x - width / 2.,
    };
    // `py_3p5` and `border_1`.
    let padding = window.rem_size() * 0.875 + px(1. + SLACK);
    Bounds::from_corners(
        point(left - px(SLACK), column.top() - padding),
        point(left + width + px(SLACK), column.bottom() + padding),
    )
}
