//! S3: the last row of the menu of "+ New session" goes to the Switch
//! workspace panel, for a folder or a machine that isn't in the menu.

use gpui_kit::FocusHandle;

use super::new_session::{HERE, IN_B, NEW};
use super::*;
use crate::features::palette::Category;
use crate::shared::language;

const ANOTHER: &str = "menu-gentle::OpenWorkspaces";
const KEYS: &str = "menu-gentle::OpenWorkspaces-keys";
const SAYS: &str = "Another folder or machine…";

impl Home {
    /// The category of the panel that is open, if it is.
    fn panel(&self) -> Option<Category> {
        self.workspace.read_with(&self.cx, |ws, cx| {
            let Some((Overlay::Palette(view), _)) = &ws.overlay else {
                return None;
            };
            Some(view.read(cx).category())
        })
    }

    fn keyboard(&mut self) -> Option<FocusHandle> {
        self.cx.update(|window, cx| window.focused(cx))
    }

    fn leaves_spaces(&mut self, count: usize) {
        act(&self.workspace, &mut self.cx, |ws, _, cx| {
            ws.spaces.truncate(count);
            ws.current = 0;
            cx.notify();
        });
    }
}

/// It is under the places, apart from them, with the panel's shortcut. A click
/// opens the panel over the Command center, and creates nothing.
#[gpui::test]
fn the_last_row_opens_the_panel(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.new_session();
    let [here, in_b, another] = [HERE, IN_B, ANOTHER].map(|row| home.bounds(row));
    let apart = another.top() - in_b.bottom();
    assert!(apart > in_b.top() - here.bottom(), "{apart:?}");
    assert!(home.bounds(KEYS).left() > another.left(), "its shortcut");
    home.says(SAYS);
    home.click(ANOTHER);
    home.redraw();
    assert_eq!(home.panel(), Some(Category::Workspaces));
    assert!(at_home(&home.workspace, &mut home.cx));
    assert!(!home.shows(ANOTHER), "the menu goes");
    assert_eq!((home.tabs(), home.started.get()), (3, 0));
}

/// By the keyboard too, and what is typed then goes to the panel.
#[gpui::test]
fn the_keyboard_opens_the_panel(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.types("fix");
    home.keys("tab tab tab tab enter");
    home.redraw();
    home.keys("up enter");
    home.redraw();
    assert_eq!(home.panel(), Some(Category::Workspaces));
    home.types("zzz");
    home.keys("escape");
    home.redraw();
    assert_eq!(home.panel(), None);
    assert_eq!(home.message(), "fix");
}

/// With no workspace the menu opens too, with its one new session, before the
/// welcome is known.
#[gpui::test]
fn it_is_there_with_no_workspace(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.says_nothing_yet();
    home.leaves_spaces(0);
    home.new_session();
    assert!(home.shows(HERE) && !home.shows(IN_B));
    home.click(ANOTHER);
    home.redraw();
    assert_eq!(home.panel(), Some(Category::Workspaces));
}

/// Who a message goes to is chosen among places and sessions only.
#[gpui::test]
fn the_menu_of_the_recipient_has_no_such_row(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.click("command-center-target");
    home.redraw();
    assert!(home.shows(IN_B) && home.shows("command-center-target-0"));
    assert!(!home.shows(ANOTHER));
    home.quiet_about(SAYS);
}

/// Esc in the panel goes back to the Command center with its text, the one
/// chosen and the keyboard as they were: in the message, or in the map.
#[gpui::test]
fn esc_goes_back_to_everything_as_it_was(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.target("command-center-target-0");
    home.types("fix");
    // From the message, and then past Send, New session, the search and the view.
    for from in ["", "tab tab tab tab tab tab tab"] {
        if !from.is_empty() {
            home.keys(from);
        }
        let keyboard = home.keyboard();
        home.new_session();
        home.click(ANOTHER);
        home.redraw();
        assert_eq!(home.panel(), Some(Category::Workspaces));
        assert_ne!(home.keyboard(), keyboard);
        home.keys("escape");
        home.redraw();
        assert_eq!(home.panel(), None);
        assert!(at_home(&home.workspace, &mut home.cx));
        assert_eq!(home.keyboard(), keyboard, "from {from:?}");
        assert_eq!(home.talks_to(), "One");
        assert_eq!(home.message(), "fix");
    }
    assert_eq!((home.tabs(), home.started.get()), (3, 0));
    assert!(home.sent(ONE, 0).is_empty());
}

/// Whole at any width and interface size, in the longer language too.
#[gpui::test]
fn the_row_is_whole(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.cx.update(|_, cx| language::use_for_test("es", cx));
    for (width, scale) in [(1440., 0.8), (760., 1.), (500., 1.5)] {
        home.resized(width, 900., scale);
        home.new_session();
        let (row, keys) = (home.bounds(ANOTHER), home.bounds(KEYS));
        let what = format!("{width} px at {scale}: {row:?}, {keys:?}");
        assert!(row.left() >= px(0.) && row.right() <= px(width), "{what}");
        assert!(keys.right() <= row.right(), "{what}");
        assert!(row.bottom() <= px(900.), "{what}");
        home.keys("escape");
        home.redraw();
        assert!(home.shows(NEW) && !home.shows(ANOTHER), "{what}");
    }
}
