//! S8: the browser panel the sessions share is the Command center's too: the
//! same pages, in the same place. A link clicked there opens in it, and the
//! Command center stays as it is.

use gentle_core::browser::CardLayout;
use gentle_core::web_browsers::AgentPages;
use gpui_kit::{Bounds, MouseButton, Pixels, point};

use super::*;
use crate::features::browser::{
    BrowserEvent, BrowserPanel, card_layout, external, set_card_layout,
};

const GUIDE: &str = "https://example.com/guide";

impl Home {
    /// Where pages dock at the right, as the user left them.
    fn docked(cx: &mut TestAppContext) -> Self {
        let home = Self::new(cx);
        home.cx.cx.update(|cx| {
            let docked = CardLayout {
                docked: true,
                ..card_layout(cx)
            };
            set_card_layout(docked, false, cx)
        });
        home
    }

    /// The agent that floats in a new canvas, shown.
    pub(super) fn floats_in_a_canvas(&mut self) -> Entity<SessionView> {
        use gpui_kit::{AppContext as _, Focusable as _};

        use crate::features::canvas::CanvasView;
        use crate::shared::pane::{PaneFactories, PaneItem, PaneKind};
        let path = self.dir.0.join("canvas.json");
        act(&self.workspace, &mut self.cx, |ws, window, cx| {
            let mut factories = PaneFactories::get(cx);
            factories.canvas = Some(Rc::new(|path, window, cx| {
                let view = cx.new(|cx| CanvasView::open(path, window, cx));
                PaneItem {
                    kind: PaneKind::Canvas,
                    focus: view.focus_handle(cx),
                    view: view.into(),
                    title: Rc::new(|_| "canvas".into()),
                    unsaved: None,
                }
            }));
            cx.set_global(factories);
            ws.leave_command_center(window, cx);
            ws.open_tab(PaneKind::Canvas, path, None, None, window, cx)
        });
        self.click("canvas-agent");
        self.workspace.read_with(&self.cx, |ws, cx| {
            ws.pane_agent(ws.focused_pane().unwrap(), cx).unwrap()
        })
    }

    /// The notices of the bell nobody read.
    fn unread(&self) -> usize {
        self.workspace
            .read_with(&self.cx, |ws, cx| ws.notices.read(cx).unread())
    }

    fn open_page(&mut self, url: &str, show: bool) {
        act(&self.workspace, &mut self.cx, |ws, window, cx| {
            ws.open_web(url.into(), None, show, window, cx)
        });
        self.redraw();
    }

    fn page(&self, n: usize) -> Option<Entity<BrowserPanel>> {
        self.workspace.read_with(&self.cx, |ws, cx| {
            Some(ws.find_stage(&n.to_string(), cx)?.1)
        })
    }

    /// The address of each page there is.
    fn addresses(&self) -> Vec<String> {
        let pages = (1..).map_while(|n| self.page(n));
        pages
            .map(|page| page.read_with(&self.cx, |page, _| page.url().to_owned()))
            .collect()
    }

    fn covered(&self, n: usize) -> bool {
        let page = self.page(n).unwrap();
        page.read_with(&self.cx, |page, cx| page.surface().read(cx).is_covered())
    }

    /// Where the card of page `n` is drawn, when it is and nothing covers it.
    fn seen(&self, n: usize) -> Option<Bounds<Pixels>> {
        let page = self.page(n)?;
        let at = page.read_with(&self.cx, |page, _| page.navigation_bounds());
        at.filter(|_| !self.covered(n))
    }

    fn screen(&mut self) -> Bounds<Pixels> {
        self.bounds("command-center")
    }

    fn stays(&mut self) -> bool {
        at_home(&self.workspace, &mut self.cx)
    }

    /// On the first letters of what the chosen one said.
    fn first_words(&mut self) -> gpui_kit::Point<Pixels> {
        let said = self.bounds("command-center-said");
        point(said.left() + px(12.), said.top() + px(8.))
    }

    fn follow_link(&mut self) {
        let at = self.first_words();
        self.cx.simulate_click(at, Modifiers::none());
        self.cx.run_until_parked();
        self.redraw();
    }
}

/// The pages shown with a session show there too, in the same order and as
/// wide, beside the Command center. Going back and forth keeps them: none is
/// made or loaded again. Without them it has all the room it had.
#[gpui::test]
fn the_pages_of_the_sessions_show_there(cx: &mut TestAppContext) {
    let mut home = Home::docked(cx);
    let alone = home.screen();
    home.at_tab(11);
    let placed = Rc::new(Cell::new((0, false)));
    act(&home.workspace, &mut home.cx, |ws, window, cx| {
        ws.open_web("about:blank#first".into(), None, true, window, cx);
        // A headless window has no native page: where it would go.
        let page = ws.find_stage("1", cx).unwrap().1;
        let surface = page.read(cx).surface().clone();
        surface.update(cx, |surface, _| surface.placements = Some(placed.clone()));
    });
    home.open_page("about:blank#second", true);
    let places = [1, 2].map(|n| home.seen(n).expect("docked with the session"));
    let pages = [1, 2].map(|n| home.page(n).unwrap());
    for _ in 0..2 {
        home.back_home();
        home.redraw();
        assert!(home.stays());
        assert_eq!([1, 2].map(|n| home.seen(n)), places.map(Some));
        assert!(placed.get().1, "its page is on screen");
        assert_eq!([1, 2].map(|n| home.page(n).unwrap()), pages);
        assert!(home.screen().right() <= places[0].left());
        home.at_tab(11);
        home.redraw();
        assert_eq!([1, 2].map(|n| home.seen(n)), places.map(Some));
    }
    home.back_home();
    for _ in 0..2 {
        act(&home.workspace, &mut home.cx, |ws, window, cx| {
            let answer = std::sync::mpsc::channel().0;
            ws.browser_request(json!({"op": "close", "tab": "1"}), answer, window, cx)
        });
        home.redraw();
    }
    assert!(home.addresses().is_empty());
    assert_eq!(home.screen(), alone);
}

/// A click on a link of what a session last said opens it in the panel. The
/// Command center stays, with who was chosen, what was written, the keyboard
/// and what was being read where it was, also when it goes to one column.
#[gpui::test]
fn a_link_opens_beside_it(cx: &mut TestAppContext) {
    let mut home = Home::docked(cx);
    home.cx.simulate_resize(size(px(1500.), px(500.)));
    home.said(ONE, &format!("[Read the guide]({GUIDE}) first"));
    let tasks = (0..7).map(|n| gentle_core::tools::TodoTask {
        title: format!("Task {n}"),
        status: "pending".into(),
        note: None,
    });
    let (agent, tasks) = (home.agents[ONE].clone(), tasks.collect());
    act(&home.workspace, &mut home.cx, |_, _, cx| {
        agent.update(cx, |agent, cx| agent.apply_todo(tasks, cx))
    });
    home.target("command-center-target-0");
    home.types("half a thought");
    let over_panel = home.bounds("command-center-panel");
    home.wheel("command-center-panel", -60.);
    let read_at = home.first_words();
    assert!(read_at.y < over_panel.bottom(), "still in sight");
    let wide = home.screen();
    home.follow_link();
    assert!(home.stays());
    assert_eq!(home.addresses(), [GUIDE]);
    let page = home.seen(1).expect("on screen");
    assert!(home.screen().right() <= page.left());
    let (panel, map) = (
        home.bounds("command-center-panel"),
        home.bounds("command-center-map"),
    );
    assert!(panel.bottom() <= map.top(), "one column, by its own width");
    assert!((home.first_words().y - read_at.y).abs() < px(1.));
    assert_eq!(home.talks_to(), "One");
    home.types("!");
    assert_eq!(home.message(), "half a thought!");
    // The same page again is the same card.
    home.follow_link();
    assert_eq!(home.addresses(), [GUIDE]);
    let read_at = home.first_words();
    act(&home.workspace, &mut home.cx, |ws, window, cx| {
        let answer = std::sync::mpsc::channel().0;
        ws.browser_request(json!({"op": "close", "tab": "1"}), answer, window, cx)
    });
    home.redraw();
    assert_eq!(home.screen(), wide);
    assert!((home.first_words().y - read_at.y).abs() < px(1.));
}

/// The panel of a session lists what its conversation points to, the last five
/// first, and choosing one opens it as a link of what it said does.
#[gpui::test]
fn the_panel_lists_the_resources_of_a_session(cx: &mut TestAppContext) {
    let mut home = Home::docked(cx);
    home.target("command-center-target-0");
    assert!(!home.shows("command-center-resource-0"), "none yet");
    let pages = (1..=6).map(|n| format!("https://github.com/a/b/pull/{n}"));
    let pages: Vec<_> = pages.collect();
    home.said(ONE, &format!("{} {GUIDE}", pages.join(" ")));
    assert!(home.shows("command-center-resource-4"));
    assert!(!home.shows("command-center-resource-5"));
    home.says("Pull request, a/b #6");
    home.quiet_about("Pull request, a/b #1");
    home.click("command-center-resource-0");
    home.redraw();
    assert!(home.stays());
    assert_eq!(home.addresses(), [GUIDE]);
    // Another session has its own.
    home.target("command-center-target-1");
    assert!(!home.shows("command-center-resource-0"));
}

/// Coming back to it narrower than it was left starts at its top: what the
/// panel had scrolled beside the map is not where the only column is. As wide
/// as it was left, the panel is where it was.
#[gpui::test]
fn coming_back_narrower_starts_at_the_top(cx: &mut TestAppContext) {
    let mut home = Home::docked(cx);
    let resize = |home: &mut Home, width: f32| {
        home.cx.simulate_resize(size(px(width), px(500.)));
        home.redraw();
    };
    home.said(ONE, &"A long line of what it said. ".repeat(80));
    home.target("command-center-target-0");
    resize(&mut home, 760.);
    let top = home.first_words();
    resize(&mut home, 1500.);
    home.wheel("command-center-panel", -60.);
    let read_at = home.first_words();
    home.at_tab(11);
    home.back_home();
    home.redraw();
    assert_eq!(home.first_words(), read_at);
    home.at_tab(11);
    resize(&mut home, 760.);
    home.back_home();
    home.redraw();
    assert_eq!(home.first_words(), top);
}

/// What a subagent said has links too. One that isn't a web page, or that is
/// set to open outside the app, opens there as before.
#[gpui::test]
fn each_link_opens_where_it_should(cx: &mut TestAppContext) {
    let mut home = Home::docked(cx);
    let tasks = json!([{"summary": {"id": "b", "agent": "worker", "label": "Read",
        "prompt": "Read it", "status": "completed", "createdAt": 20},
        "thread": {"dropped": 0, "items": [
            {"kind": "text", "text": format!("[Read the guide]({GUIDE}) first")}]}}]);
    let activity = json!({"schema": "gentle-agents.activity/v1", "summary": {}, "tasks": tasks});
    let widget = UiMethod::SetWidget {
        key: "gentle-agents".into(),
        lines: Some(vec![activity.to_string()]),
        placement: None,
    };
    home.works(THREE);
    home.ask(THREE, "a", widget);
    home.redraw();
    home.click("command-center-agent-2-0");
    home.redraw();
    home.follow_link();
    assert!(home.stays());
    assert_eq!(home.addresses(), [GUIDE]);
    assert!(home.seen(1).is_some());
    assert_eq!(home.cx.opened_url(), None);

    home.said(ONE, "[Write to them](mailto:me@example.com) first");
    home.target("command-center-target-0");
    home.follow_link();
    let opened = home.cx.opened_url();
    assert_eq!(opened.as_deref(), Some("mailto:me@example.com"));
    home.cx
        .update(|_, cx| external::set_test_agent_pages(AgentPages::Browser, cx));
    home.said(ONE, "[Read the other](https://example.com/other) first");
    home.redraw();
    home.follow_link();
    let opened = home.cx.opened_url();
    assert_eq!(opened.as_deref(), Some("https://example.com/other"));
    assert_eq!(home.addresses(), [GUIDE]);
    assert!(home.stays());
}

/// A page an agent opens by itself, shown or not, new or in the split of a
/// tab, takes neither the screen nor the keyboard.
#[gpui::test]
fn an_agents_page_leaves_the_user_there(cx: &mut TestAppContext) {
    let mut home = Home::docked(cx);
    home.at_tab(11);
    home.open_page(GUIDE, true);
    let split = home.page(1).unwrap();
    act(&home.workspace, &mut home.cx, |ws, window, cx| {
        ws.promote_browser(&split, window, cx)
    });
    home.back_home();
    home.types("half");
    for (op, seen) in [
        (json!({"op": "open", "url": "https://example.com/a"}), None),
        (
            json!({"op": "open", "url": "https://example.com/b", "show": true}),
            Some(3),
        ),
        (
            json!({"op": "open", "url": GUIDE, "name": "it", "show": true}),
            None,
        ),
        (json!({"op": "pick", "tab": "2"}), Some(2)),
    ] {
        let what = op.to_string();
        act(&home.workspace, &mut home.cx, |ws, window, cx| {
            ws.browser_request(op, std::sync::mpsc::channel().0, window, cx)
        });
        home.redraw();
        assert!(home.stays(), "{what}");
        if let Some(n) = seen {
            assert!(home.seen(n).is_some(), "{what}");
        }
        home.types(".");
    }
    assert_eq!(home.message(), "half....");
    let name = split.read_with(&home.cx, |page, _| page.name().map(str::to_owned));
    assert_eq!(name.as_deref(), Some("it"), "the agent took that page");
    assert!(home.covered(1), "it is in its tab");
}

/// With no room for both, the page floats over the Command center as over a
/// session, and hiding it gives all of it back.
#[gpui::test]
fn in_a_narrow_window_the_page_floats(cx: &mut TestAppContext) {
    let mut home = Home::docked(cx);
    home.cx.simulate_resize(size(px(760.), px(900.)));
    home.redraw();
    let alone = home.screen();
    home.at_tab(11);
    home.open_page("about:blank#one", true);
    let there = home.seen(1).expect("over the session");
    home.back_home();
    home.redraw();
    assert!(home.stays());
    assert_eq!(home.seen(1), Some(there));
    assert_eq!(home.screen(), alone, "it takes no room from it");
    let page = home.page(1).unwrap();
    home.cx
        .update(|_, cx| page.update(cx, |_, cx| cx.emit(BrowserEvent::Hide)));
    home.redraw();
    assert_eq!(home.screen(), alone);
    assert!(home.stays());
}

/// A page in the split of a tab stays in it: a link to it opens it beside the
/// Command center, once.
#[gpui::test]
fn a_page_of_a_tabs_split_stays_in_it(cx: &mut TestAppContext) {
    let mut home = Home::docked(cx);
    home.at_tab(11);
    home.open_page(GUIDE, true);
    let split = home.page(1).unwrap();
    act(&home.workspace, &mut home.cx, |ws, window, cx| {
        ws.promote_browser(&split, window, cx)
    });
    assert!(!home.covered(1));
    home.back_home();
    assert!(home.covered(1), "not over the Command center");
    home.said(ONE, &format!("[Read the guide]({GUIDE}) first"));
    home.target("command-center-target-0");
    for _ in 0..2 {
        home.follow_link();
        assert!(home.stays());
        assert_eq!(home.addresses(), [GUIDE, GUIDE]);
        assert!(home.seen(2).is_some());
    }
    assert!(split.read_with(&home.cx, |page, _| page.pane().is_some()));
    home.at_tab(11);
    home.redraw();
    assert!(!home.covered(1), "still in its tab");
}

/// A page zoomed over a session goes back to its place there, as over another
/// tab; one zoomed there covers it until it is left.
#[gpui::test]
fn a_zoomed_page_covers_only_where_it_was_zoomed(cx: &mut TestAppContext) {
    let mut home = Home::docked(cx);
    home.at_tab(11);
    home.open_page("about:blank#one", true);
    let docked = home.seen(1);
    let page = home.page(1).unwrap();
    for back in [true, false] {
        home.cx
            .update(|window, cx| page.update(cx, |page, cx| page.maximize(window, cx)));
        home.redraw();
        assert_ne!(home.seen(1), docked);
        if back {
            home.back_home();
        } else {
            home.at_tab(11);
        }
        home.redraw();
        assert_eq!(home.seen(1), docked);
    }
}

/// The native page draws over everything: it hides under the menus of the
/// Command center, and comes back when they go.
#[gpui::test]
fn a_page_hides_under_the_menus(cx: &mut TestAppContext) {
    let mut home = Home::docked(cx);
    home.said(ONE, &format!("[Read the guide]({GUIDE}) first"));
    home.target("command-center-target-0");
    home.open_page("about:blank#one", true);
    assert!(home.seen(1).is_some());
    let at = home.first_words();
    let open = |home: &mut Home, menu| {
        if menu == "the link's" {
            home.cx
                .simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
            home.cx
                .simulate_mouse_up(at, MouseButton::Right, Modifiers::none());
        } else if menu == "who gets it" {
            home.click("command-center-target");
        } else {
            home.click("command-center-new");
        }
        home.redraw();
    };
    for menu in ["the link's", "who gets it", "where a new one goes"] {
        open(&mut home, menu);
        assert!(home.seen(1).is_none(), "under {menu} menu");
        home.keys("escape");
        home.redraw();
        assert!(home.seen(1).is_some(), "after {menu} menu");
        // Left open, it goes with the screen.
        open(&mut home, menu);
        home.at_tab(11);
        home.redraw();
        assert!(home.seen(1).is_some(), "{menu} menu left open");
        home.back_home();
        home.redraw();
    }
}

/// S4: a link of a notice has the same menu, also when its session said
/// nothing.
#[gpui::test]
fn a_link_of_a_notice_has_its_menu(cx: &mut TestAppContext) {
    let mut home = Home::docked(cx);
    let text = format!("[Read the guide]({GUIDE}) first");
    let about = json!({"recipientSessionId": "s2", "message": text});
    let args = json!({"recipient_session_id": "s2", "message": text});
    let tool = "orchestrator_send_message";
    let messages = json!([
        {"role": "assistant", "content": [
            {"type": "toolCall", "id": "1", "name": tool, "arguments": args}]},
        {"role": "toolResult", "toolCallId": "1", "toolName": tool, "content": [],
            "details": {"gentleAgents": about}}]);
    home.attached_to(ONE, "s1", messages);
    home.target("command-center-target-0");
    home.redraw();
    for says in [false, true] {
        if says {
            home.said(ONE, "Done");
        }
        assert_eq!(home.shows("command-center-said"), says);
        home.cx
            .write_to_clipboard(gpui_kit::ClipboardItem::new_string("before".into()));
        let words = home.bounds("command-center-notice-text-all");
        let at = point(words.left() + px(12.), words.top() + px(8.));
        home.cx
            .simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
        home.cx
            .simulate_mouse_up(at, MouseButton::Right, Modifiers::none());
        home.redraw();
        home.keys("down enter");
        home.redraw();
        let copied = home.cx.read_from_clipboard().and_then(|item| item.text());
        assert_eq!(copied.as_deref(), Some(GUIDE), "said something: {says}");
    }
}

/// Zoomed there it hides the screen, so what needs the user is told as from
/// a tab, until it goes back to its place.
#[gpui::test]
fn a_zoomed_page_hides_nothing_that_needs_you(cx: &mut TestAppContext) {
    let mut home = Home::docked(cx);
    home.open_page("about:blank#one", true);
    let page = home.page(1).unwrap();
    home.ask(ONE, "o", confirm());
    assert_eq!(home.toasts(), 0, "in sight");
    home.cx
        .update(|window, cx| page.update(cx, |page, cx| page.maximize(window, cx)));
    home.redraw();
    home.ask(TWO, "t", confirm());
    assert_eq!(home.toasts(), 1);
}

/// What ends or is told under a page zoomed from its dock wasn't seen, there or
/// over a session, until the page goes back to its place.
#[gpui::test]
fn what_ends_under_a_zoomed_page_is_not_seen(cx: &mut TestAppContext) {
    let mut home = Home::docked(cx);
    home.open_page("about:blank#one", true);
    let page = home.page(1).unwrap();
    for over_a_session in [false, true] {
        if over_a_session {
            home.at_tab(11);
        } else {
            home.target("command-center-target-0");
        }
        home.cx
            .update(|window, cx| page.update(cx, |page, cx| page.maximize(window, cx)));
        home.redraw();
        home.turn(ONE, "stop");
        home.feed(
            ONE,
            [Incoming::Ui(
                serde_json::from_value(json!({"id": "n", "method": "notify",
                    "notifyType": "error", "message": format!("It broke {over_a_session}")}))
                .unwrap(),
            )],
        );
        home.redraw();
        assert!(home.unseen(11), "over a session: {over_a_session}");
        assert_eq!(home.unread(), 1, "over a session: {over_a_session}");
        home.cx
            .update(|_, cx| page.update(cx, |page, cx| page.restore(cx)));
        home.redraw();
        assert!(!home.unseen(11), "over a session: {over_a_session}");
        if over_a_session {
            assert_eq!(home.unread(), 0);
        }
        act(&home.workspace, &mut home.cx, |ws, _, cx| {
            ws.notices.update(cx, |notices, _| notices.mark_all_read())
        });
    }
}

/// The pages' button opens and shows them there, without leaving.
#[gpui::test]
fn the_pages_button_shows_them_there(cx: &mut TestAppContext) {
    let mut home = Home::docked(cx);
    home.click("pages-tray");
    home.redraw();
    home.click("new-page");
    home.redraw();
    assert!(home.stays());
    assert!(home.seen(1).is_some());
    home.types("example.com/typed");
    home.keys("enter");
    assert_eq!(home.addresses(), ["https://example.com/typed"]);
    assert!(home.stays());
}

/// The page to pick on comes out from under another one zoomed there.
#[gpui::test]
fn a_page_to_pick_on_comes_out_from_under_a_zoomed_one(cx: &mut TestAppContext) {
    let mut home = Home::docked(cx);
    home.open_page("about:blank#one", true);
    home.open_page("about:blank#two", true);
    let zoomed = home.page(2).unwrap();
    home.cx
        .update(|window, cx| zoomed.update(cx, |page, cx| page.maximize(window, cx)));
    home.redraw();
    assert!(home.seen(1).is_none());
    act(&home.workspace, &mut home.cx, |ws, window, cx| {
        let answer = std::sync::mpsc::channel().0;
        ws.browser_request(json!({"op": "pick", "tab": "1"}), answer, window, cx)
    });
    home.redraw();
    assert!(home.stays());
    assert!(home.seen(1).is_some());
}

/// It hides under the link's menu of the agent that floats in a canvas too.
#[gpui::test]
fn a_page_hides_under_a_canvas_agents_menu(cx: &mut TestAppContext) {
    let mut home = Home::docked(cx);
    let agent = home.floats_in_a_canvas();
    home.agents.push(agent);
    home.said(3, &format!("[Read the guide]({GUIDE}) first"));
    home.open_page("about:blank#one", true);
    assert!(home.seen(1).is_some());
    let said = home.bounds("answer-0-0");
    let at = point(said.left() + px(12.), said.top() + px(8.));
    home.cx
        .simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
    home.cx
        .simulate_mouse_up(at, MouseButton::Right, Modifiers::none());
    home.redraw();
    assert!(home.seen(1).is_none(), "under the menu");
    home.keys("escape");
    home.redraw();
    assert!(home.seen(1).is_some(), "after it");
}
