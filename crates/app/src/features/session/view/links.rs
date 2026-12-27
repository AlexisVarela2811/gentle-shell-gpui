//! Links in an answer: a click opens one (a web page where Configuration ›
//! Devices › Browser › Open pages says, anything else as anywhere); a
//! right-click (a long press on a touch screen) offers to copy its address,
//! which a label like “Read the guide” doesn't show and copying its text
//! doesn't give.
//!
//! The menu is the tab's own: the text reports a link's click once the
//! button is released, after the answer's selection menu has already
//! looked for something to offer.

use gpui_kit::assets::IconName;
use gpui_kit::component::Icon;
use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit::*;

use super::super::{SessionEvent, SessionView};
use crate::features::browser::external;
use crate::shared::language;

/// The open link menu: where it was asked for, and the focus to give back.
pub(in crate::features::session) struct LinkMenu {
    menu: Entity<PopupMenu>,
    position: Point<Pixels>,
    previous_focus: Option<FocusHandle>,
    _dismiss: Subscription,
}

/// The answer text's link handler: a secondary click opens the link menu,
/// any other the link (a middle click too, as the text does by default). A
/// web page goes where the pages agents open go: a card in the app, shown
/// at once, or the browser outside it. Anything else (`mailto:`, a file)
/// opens as the system does.
pub(super) fn on_link_click(
    view: WeakEntity<SessionView>,
) -> impl Fn(&SharedString, &ClickEvent, &mut Window, &mut App) + Send + Sync + 'static {
    move |url, event, window, cx| {
        if event.is_secondary() {
            let (url, position) = (url.to_string(), event.position());
            let _ = view.update(cx, |this, cx| {
                this.open_link_menu(url, position, window, cx)
            });
        } else if event.standard_click() || event.is_middle_click() {
            if !gentle_core::web_browsers::is_web_url(url) {
                cx.open_url(url);
            } else if external::agent_pages(cx).outside() {
                external::open(url, cx);
            } else {
                let url = url.to_string();
                let _ = view.update(cx, |_, cx| cx.emit(SessionEvent::OpenWeb(url)));
            }
        }
    }
}

impl SessionView {
    fn open_link_menu(
        &mut self,
        url: String,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_link_menu(window, cx);
        let previous_focus = window.focused(cx);
        let view = cx.entity().downgrade();
        let menu = PopupMenu::build(window, cx, move |menu, _, cx| {
            menu.item(
                PopupMenuItem::new(language::text(cx, "session.view.copy_link"))
                    .icon(Icon::new(IconName::Link))
                    .on_click(move |_, _, cx| {
                        let url = url.clone();
                        let _ = view.update(cx, |this, cx| this.copy_text(url, cx));
                    }),
            )
        });
        menu.focus_handle(cx).focus(window, cx);
        let dismiss = cx.subscribe_in(&menu, window, |this, menu, _: &DismissEvent, window, cx| {
            if this
                .live
                .link_menu
                .as_ref()
                .is_some_and(|m| &m.menu == menu)
            {
                this.close_link_menu(window, cx);
            }
        });
        self.live.link_menu = Some(LinkMenu {
            menu,
            position,
            previous_focus,
            _dismiss: dismiss,
        });
        cx.notify();
    }

    fn close_link_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = self.live.link_menu.take() else {
            return;
        };
        if open.menu.focus_handle(cx).contains_focused(window, cx)
            && let Some(previous) = open.previous_focus
        {
            previous.focus(window, cx);
        }
        cx.notify();
    }

    /// The link menu is open, and on screen: it has the keyboard.
    pub(crate) fn link_menu_shows(&self, window: &Window, cx: &App) -> bool {
        let open = self.live.link_menu.as_ref();
        open.is_some_and(|open| open.menu.focus_handle(cx).contains_focused(window, cx))
    }

    /// The link menu over everything, where it was asked for.
    pub(crate) fn render_link_menu(&self) -> Option<AnyElement> {
        let open = self.live.link_menu.as_ref()?;
        Some(
            deferred(
                anchored()
                    .position(open.position)
                    .snap_to_window_with_margin(px(8.))
                    .child(open.menu.clone()),
            )
            .with_priority(1)
            .into_any_element(),
        )
    }
}
