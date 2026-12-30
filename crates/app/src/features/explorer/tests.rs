//! The explorer in a headless window over a temporary folder: what it lists,
//! when, and which rows it draws.

use std::cell::RefCell;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::rc::Rc;

// Not a glob: GPUI exports a `test` attribute that would shadow `#[test]`.
use gpui_kit::{
    Bounds, Entity, Pixels, Task, TestAppContext, VisualTestContext, point, px, rems, size,
};

use gentle_core::backend::Backend;

use super::{ExplorerEvent, ExplorerView};

/// A temporary folder, removed when dropped.
struct Temp(PathBuf);

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn temp(name: &str) -> Temp {
    let dir = std::env::temp_dir().join(format!("gs-explorer-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    Temp(dir)
}

/// A file, a folder, a repository and (on Unix) links to both folders.
fn project(root: &Path) {
    std::fs::write(root.join("notes.txt"), "").unwrap();
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(root.join("src/main.rs"), "").unwrap();
    std::fs::create_dir_all(root.join("repo/.git")).unwrap();
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(root.join("src"), root.join("linked")).unwrap();
        std::os::unix::fs::symlink(root.join("repo"), root.join("linked-repo")).unwrap();
    }
}

fn init(cx: &mut TestAppContext) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        cx.set_reduce_motion(true);
    });
}

fn open(cx: &mut TestAppContext, dir: PathBuf) -> (Entity<ExplorerView>, &mut VisualTestContext) {
    open_with(cx, dir, Vec::new())
}

fn open_with(
    cx: &mut TestAppContext,
    dir: PathBuf,
    recent: Vec<PathBuf>,
) -> (Entity<ExplorerView>, &mut VisualTestContext) {
    open_on(cx, dir, recent, Backend::Local)
}

fn open_on(
    cx: &mut TestAppContext,
    dir: PathBuf,
    recent: Vec<PathBuf>,
    backend: Backend,
) -> (Entity<ExplorerView>, &mut VisualTestContext) {
    init(cx);
    let (view, cx) = cx.add_window_view(|window, cx| {
        ExplorerView::new(dir, Task::ready(recent), backend, window, cx)
    });
    cx.run_until_parked();
    (view, cx)
}

fn load(view: &Entity<ExplorerView>, dir: PathBuf, cx: &mut VisualTestContext) {
    view.update_in(cx, |this, window, cx| this.load(dir, None, window, cx));
}

/// The rows as shown: folders with a trailing slash.
fn shown(view: &Entity<ExplorerView>, cx: &VisualTestContext) -> Vec<String> {
    view.read_with(cx, |this, _| {
        this.shown
            .iter()
            .map(|e| format!("{}{}", e.name, if e.is_dir { "/" } else { "" }))
            .collect()
    })
}

fn dir(view: &Entity<ExplorerView>, cx: &VisualTestContext) -> PathBuf {
    view.read_with(cx, |this, _| this.dir.clone())
}

fn row(i: usize) -> &'static str {
    Box::leak(format!("explorer-row-{i}").into_boxed_str())
}

/// Redraw at `rem` px per rem (16 is 100 %, 24 is 150 %) in a window
/// `width` px wide.
fn zoom(view: &Entity<ExplorerView>, rem: f32, width: f32, cx: &mut VisualTestContext) {
    cx.simulate_resize(size(px(width), px(900.)));
    cx.update(|window, _| window.set_rem_size(px(rem)));
    view.update(cx, |_, cx| cx.notify());
    cx.run_until_parked();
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
fn lists_folders_first_marking_repositories_and_following_links(cx: &mut TestAppContext) {
    let root = temp("list");
    project(&root.0);
    let (view, cx) = open(cx, root.0.clone());

    assert_eq!(dir(&view, cx), root.0);
    let repos = view.read_with(cx, |this, _| this.repos.clone());
    if cfg!(unix) {
        assert_eq!(
            shown(&view, cx),
            ["linked/", "linked-repo/", "repo/", "src/", "notes.txt"]
        );
        assert_eq!(repos, HashSet::from(["repo".into(), "linked-repo".into()]));
    } else {
        assert_eq!(shown(&view, cx), ["repo/", "src/", "notes.txt"]);
        assert_eq!(repos, HashSet::from(["repo".into()]));
    }
}

#[gpui_kit::test]
fn the_folder_is_read_off_the_ui_thread_keeping_the_previous_one_shown(cx: &mut TestAppContext) {
    let root = temp("off-thread");
    project(&root.0);
    let (view, cx) = open(cx, root.0.clone());
    let before = shown(&view, cx);

    load(&view, root.0.join("src"), cx);
    // Navigating returns before the folder is read: the previous listing
    // stays until the new one arrives.
    assert_eq!(dir(&view, cx), root.0);
    assert_eq!(shown(&view, cx), before);

    cx.run_until_parked();
    assert_eq!(dir(&view, cx), root.0.join("src"));
    assert_eq!(shown(&view, cx), ["main.rs"]);
}

#[gpui_kit::test]
fn nothing_opens_before_the_first_folder_is_read(cx: &mut TestAppContext) {
    let root = temp("first");
    init(cx);
    let window = cx.add_window(|window, cx| {
        ExplorerView::new(
            root.0.clone(),
            Task::ready(Vec::new()),
            Backend::Local,
            window,
            cx,
        )
    });
    let view = window.root(cx).unwrap();
    let opened = Rc::new(RefCell::new(Vec::new()));
    let seen = opened.clone();
    let _subscription = cx.update(|cx| {
        cx.subscribe(&view, move |_, event: &ExplorerEvent, _| {
            if let ExplorerEvent::OpenAgent(folder) | ExplorerEvent::OpenTerminal(folder) = event {
                seen.borrow_mut().push(folder.clone());
            }
        })
    });

    window
        .update(cx, |this, window, cx| {
            this.open_agent(window, cx);
            this.open_terminal(cx);
        })
        .unwrap();
    assert!(opened.borrow().is_empty());

    cx.run_until_parked();
    window
        .update(cx, |this, window, cx| this.open_agent(window, cx))
        .unwrap();
    assert_eq!(*opened.borrow(), std::slice::from_ref(&root.0));
}

#[gpui_kit::test]
fn the_latest_navigation_wins(cx: &mut TestAppContext) {
    let root = temp("latest");
    project(&root.0);
    let (view, cx) = open(cx, root.0.clone());

    load(&view, root.0.join("src"), cx);
    load(&view, root.0.join("repo"), cx);
    cx.run_until_parked();
    assert_eq!(dir(&view, cx), root.0.join("repo"));
    assert!(shown(&view, cx).is_empty());

    load(&view, root.0.join("repo"), cx);
    load(&view, root.0.join("src"), cx);
    cx.run_until_parked();
    assert_eq!(dir(&view, cx), root.0.join("src"));
    assert_eq!(shown(&view, cx), ["main.rs"]);
}

#[gpui_kit::test]
fn going_up_selects_the_folder_left_and_clears_the_filter(cx: &mut TestAppContext) {
    let root = temp("up");
    project(&root.0);
    let (view, cx) = open(cx, root.0.join("src"));
    view.update_in(cx, |this, window, cx| {
        this.filter
            .update(cx, |state, cx| state.set_value("ma", window, cx))
    });
    cx.run_until_parked();

    view.update_in(cx, |this, window, cx| this.go_up(window, cx));
    cx.run_until_parked();
    assert_eq!(dir(&view, cx), root.0);
    view.read_with(cx, |this, cx| {
        assert_eq!(this.filter.read(cx).value(), "");
        assert_eq!(this.selected_entry().map(|e| e.name.as_str()), Some("src"));
    });
}

#[gpui_kit::test]
fn an_unreadable_folder_says_why(cx: &mut TestAppContext) {
    let root = temp("missing");
    let missing = root.0.join("gone");
    let why = std::fs::read_dir(&missing).unwrap_err().to_string();
    let (view, cx) = open(cx, missing.clone());

    assert_eq!(dir(&view, cx), missing);
    assert!(shown(&view, cx).is_empty());
    assert_eq!(view.read_with(cx, |this, _| this.error.clone()), Some(why));
}

/// A pasted absolute path is not a filter: the list says where ↵ goes,
/// nothing opens until then, and ↵ shows that folder (a file in its folder,
/// selected).
#[gpui_kit::test]
fn a_pasted_path_goes_there_on_enter(cx: &mut TestAppContext) {
    let root = temp("paste");
    project(&root.0);
    let (view, cx) = open(cx, root.0.join("src"));

    cx.simulate_input(&root.0.join("repo").display().to_string());
    cx.run_until_parked();
    view.read_with(cx, |this, _| {
        assert_eq!(this.typed.as_deref(), Some(root.0.join("repo").as_path()));
        // It completes from its folder: the folder it names comes first.
        assert_eq!(this.selected_entry().map(|e| e.name.as_str()), Some("repo"));
        assert_eq!(this.target(), Some(root.0.join("repo")));
    });
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(dir(&view, cx), root.0.join("repo"));
    view.read_with(cx, |this, cx| {
        assert_eq!(this.filter.read(cx).value(), "");
        assert_eq!(this.typed, None);
    });

    cx.simulate_input(&root.0.join("notes.txt").display().to_string());
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(dir(&view, cx), root.0);
    view.read_with(cx, |this, _| {
        assert_eq!(
            this.selected_entry().map(|e| e.name.as_str()),
            Some("notes.txt")
        );
    });
}

#[gpui_kit::test]
fn a_long_folder_draws_the_rows_in_view_and_follows_the_selection(cx: &mut TestAppContext) {
    let root = temp("long");
    for i in 0..300 {
        std::fs::write(root.0.join(format!("file-{i:03}")), "").unwrap();
    }
    let (view, cx) = open(cx, root.0.clone());

    // Rows keep their place and size (as drawn before the list was virtual).
    assert_eq!(
        cx.debug_bounds(row(0)),
        Some(gpui_kit::Bounds::new(
            point(px(629.), px(361.)),
            size(px(662.), px(32.))
        ))
    );
    assert!(cx.debug_bounds(row(299)).is_none());

    // ↑ from the first row wraps to the last, scrolled into view.
    cx.simulate_keystrokes("up");
    cx.run_until_parked();
    assert_eq!(view.read_with(cx, |this, _| this.selected), 299);
    assert!(cx.debug_bounds(row(299)).is_some());
    assert!(cx.debug_bounds(row(0)).is_none());
}

/// What ⌘↵ would open now.
fn opens(view: &Entity<ExplorerView>, cx: &mut VisualTestContext) -> Vec<PathBuf> {
    let opened = Rc::new(RefCell::new(Vec::new()));
    let seen = opened.clone();
    let _subscription = cx.update(|_, cx| {
        cx.subscribe(view, move |_, event: &ExplorerEvent, _| {
            if let ExplorerEvent::OpenAgent(folder) = event {
                seen.borrow_mut().push(folder.clone());
            }
        })
    });
    view.update_in(cx, |this, window, cx| this.open_agent(window, cx));
    opened.take()
}

fn drawn(selector: &'static str, cx: &mut VisualTestContext) -> bool {
    cx.run_until_parked();
    cx.debug_bounds(selector).is_some()
}

/// The recent folders top the folder the explorer opened on while nothing is
/// typed, under a Recent header, the first one selected: ⌘↵ opens it and ↵
/// browses into it. Typing or browsing elsewhere lists only the folder's
/// entries; coming back brings them again, keeping the folder left selected.
#[gpui_kit::test]
fn recent_folders_top_the_folder_it_opened_on(cx: &mut TestAppContext) {
    let root = temp("recent");
    project(&root.0);
    let elsewhere = temp("recent-elsewhere");
    std::fs::create_dir_all(elsewhere.0.join("inner")).unwrap();
    let other = root.0.join("repo");
    // The folder shown is no recent row of its own (Open here opens it),
    // however it was reached.
    let itself = dunce::canonicalize(&root.0).unwrap();
    let recent = vec![elsewhere.0.clone(), itself, other.clone()];
    let (view, cx) = open_with(cx, root.0.clone(), recent);

    assert!(drawn("explorer-recent-header", cx));
    assert!(drawn("explorer-recent-0", cx));
    assert!(drawn("explorer-recent-1", cx));
    assert!(!drawn("explorer-recent-2", cx));
    assert!(drawn("explorer-row-0", cx), "the folder's entries follow");
    // The recent rows draw above the entries.
    assert!(bounds("explorer-recent-1", cx).bottom() <= bounds("explorer-row-0", cx).top());
    assert_eq!(opens(&view, cx), std::slice::from_ref(&elsewhere.0));

    // ↓ moves to the second recent folder, then into the entries.
    cx.simulate_keystrokes("down");
    assert_eq!(opens(&view, cx), std::slice::from_ref(&other));
    cx.simulate_keystrokes("down");
    let first_entry = shown(&view, cx)[0].trim_end_matches('/').to_string();
    assert_eq!(opens(&view, cx), [root.0.join(&first_entry)]);

    // Typing filters the entries only.
    cx.simulate_input("src");
    assert!(!drawn("explorer-recent-0", cx));
    assert!(!drawn("explorer-recent-header", cx));
    assert_eq!(shown(&view, cx), ["src/"]);
    assert_eq!(opens(&view, cx), [root.0.join("src")]);
    // Esc clears the filter and they come back.
    cx.simulate_keystrokes("escape");
    assert!(drawn("explorer-recent-0", cx));

    // ↵ on a recent folder browses into it, without the recent rows.
    view.update_in(cx, |this, window, cx| {
        this.selected = 0;
        this.enter(0, window, cx)
    });
    cx.run_until_parked();
    assert_eq!(dir(&view, cx), elsewhere.0);
    assert_eq!(shown(&view, cx), ["inner/"]);
    assert!(!drawn("explorer-recent-0", cx));
    assert_eq!(opens(&view, cx), [elsewhere.0.join("inner")]);

    // Back on the folder it opened on, from `src`: they show again and
    // `src` stays selected.
    load(&view, root.0.join("src"), cx);
    cx.run_until_parked();
    view.update_in(cx, |this, window, cx| this.go_up(window, cx));
    cx.run_until_parked();
    assert!(drawn("explorer-recent-0", cx));
    assert_eq!(opens(&view, cx), [root.0.join("src")]);
}

/// Issue #1816: recent folders on a slow disk come after the folder is
/// listed. They top it with the first one selected, as when they come with
/// it, unless a row was picked meanwhile: ⌘↵ still opens that one.
#[gpui_kit::test]
fn recent_folders_that_come_late_keep_the_picked_row(cx: &mut TestAppContext) {
    let root = temp("recent-late");
    project(&root.0);
    let recent = root.0.join("repo");
    init(cx);
    // The first entry, picked by going down and back up to it.
    for picked in [false, true] {
        let (answer, answered) = async_channel::bounded(1);
        let checked = cx
            .executor()
            .spawn(async move { answered.recv().await.unwrap() });
        let (view, cx) = cx.add_window_view(|window, cx| {
            ExplorerView::new(root.0.clone(), checked, Backend::Local, window, cx)
        });
        assert!(drawn("explorer-row-0", cx), "the folder doesn't wait");
        assert!(!drawn("explorer-recent-0", cx));
        let first = root.0.join(shown(&view, cx)[0].trim_end_matches('/'));
        if picked {
            cx.simulate_keystrokes("down up");
        }
        assert_eq!(opens(&view, cx), std::slice::from_ref(&first));

        answer.try_send(vec![recent.clone()]).unwrap();
        assert!(drawn("explorer-recent-0", cx));
        let expected = if picked { &first } else { &recent };
        assert_eq!(opens(&view, cx), std::slice::from_ref(expected));
    }
}

/// With no recent folder the list is the folder's entries alone.
#[gpui_kit::test]
fn without_recent_folders_no_header_shows(cx: &mut TestAppContext) {
    let root = temp("no-recent");
    project(&root.0);
    let (_view, cx) = open(cx, root.0.clone());
    assert!(!drawn("explorer-recent-header", cx));
    assert!(drawn("explorer-row-0", cx));
}

/// How wide `text` draws in the crumbs' type at the window's zoom.
fn crumb_text_width(text: &str, cx: &mut VisualTestContext) -> Pixels {
    let text = text.to_string();
    cx.update(|window, _| {
        let size = rems(13. / 16.).to_pixels(window.rem_size());
        let run = window.text_style().to_run(text.len());
        window
            .text_system()
            .shape_line(text.into(), size, &[run], None)
            .width
    })
}

/// `explorer-crumb-{i}` for every depth a test path reaches, kept for the
/// whole run because `debug_bounds` looks selectors up by `&'static str`.
static CRUMB_SELECTORS: std::sync::LazyLock<Vec<String>> =
    std::sync::LazyLock::new(|| (0..64).map(|i| format!("explorer-crumb-{i}")).collect());

#[gpui_kit::test]
fn a_deep_path_shows_the_whole_current_folder_dropping_the_first_crumbs(cx: &mut TestAppContext) {
    let root = temp("deep");
    let mut deep = root.0.clone();
    for i in 0..8 {
        deep.push(format!("a-rather-long-folder-name-{i}"));
    }
    deep.push("the-current-folder");
    std::fs::create_dir_all(&deep).unwrap();
    // One crumb less than components on Windows: the drive prefix and the
    // root merge into a single `C:\` crumb.
    let last = gentle_core::explorer::local_crumbs(&deep).len() - 1;
    let current: &'static str = Box::leak(format!("explorer-crumb-{last}").into_boxed_str());
    let (view, cx) = open(cx, deep);

    for (rem, width) in [(12.8, 1920.), (16., 1920.), (24., 1920.), (24., 800.)] {
        zoom(&view, rem, width, cx);
        let crumbs = bounds("explorer-crumbs", cx);
        let shown = bounds(current, cx);
        let at = format!("{rem} px rem, {width} px window");
        assert!(inside(shown, crumbs), "current folder clipped at {at}");
        assert!(
            shown.right() <= bounds("explorer-open-agent", cx).left(),
            "current folder under the button at {at}"
        );
        assert!(
            shown.size.width >= crumb_text_width("the-current-folder", cx),
            "current folder truncated at {at}"
        );
        // The earliest crumbs are the ones that give way.
        assert!(
            !inside(bounds("explorer-crumb-0", cx), crumbs),
            "first crumb still shown at {at}"
        );
        // ...without leaving room empty: the first crumb still showing sits
        // at the left edge, cut or after its chevron, not further in.
        let first_shown = CRUMB_SELECTORS[..last]
            .iter()
            .map(|selector| bounds(selector, cx))
            .find(|b| b.right() > crumbs.left())
            .expect("a crumb before the current one shows");
        assert!(
            first_shown.left() <= crumbs.left() + px(1.5 * rem),
            "empty room before the crumbs at {at}"
        );
    }
}

#[gpui_kit::test]
fn the_footer_keeps_close_in_the_panel_at_any_zoom(cx: &mut TestAppContext) {
    let root = temp("footer");
    let (view, cx) = open(cx, root.0.clone());

    for (rem, width) in [
        (24., 1920.),
        (24., 800.),
        (16., 560.),
        (16., 1920.),
        (12.8, 1920.),
    ] {
        zoom(&view, rem, width, cx);
        let at = format!("{rem} px rem, {width} px window");
        let panel = bounds("explorer", cx);
        let close = bounds("explorer-close", cx);
        assert!(
            inside(close, panel) && close.right() <= px(width),
            "esc close clipped at {at}"
        );
        // Every other hint shows whole or not at all (dropped off the row).
        let hints = bounds("explorer-hints", cx);
        for key in ["explorer-agent", "explorer-terminal"] {
            let key_bounds = bounds(key, cx);
            assert!(
                inside(key_bounds, hints) || key_bounds.top() >= hints.bottom(),
                "{key} cut at {at}"
            );
        }
    }
}

/// With agents in a WSL distro the header gains the button that crosses
/// trees (the distro's from here, Windows' once in the distro, as on
/// Windows it starts there); the path yields to it, never Open here.
#[gpui_kit::test]
fn the_tree_switch_keeps_open_here_in_the_panel_at_any_zoom(cx: &mut TestAppContext) {
    let root = temp("distro");
    let (view, cx) = open_on(
        cx,
        root.0.clone(),
        Vec::new(),
        Backend::Wsl {
            distro: "Ubuntu-24.04".into(),
        },
    );

    for (rem, width) in [(24., 1920.), (24., 800.), (16., 560.), (12.8, 1920.)] {
        zoom(&view, rem, width, cx);
        let at = format!("{rem} px rem, {width} px window");
        let panel = bounds("explorer", cx);
        let switch = bounds("explorer-switch", cx);
        let open = bounds("explorer-open-agent", cx);
        assert!(inside(switch, panel), "tree switch clipped at {at}");
        assert!(
            inside(open, panel) && switch.right() <= open.left(),
            "Open here clipped at {at}"
        );
        assert!(bounds("explorer-crumbs", cx).right() <= switch.left());
    }
}

/// Picking, a folder that couldn't be listed is never chosen: neither its
/// main action (Pick) nor ⌘↵ chooses it, and the reason stays shown. A
/// folder listed empty is chosen as any other.
#[gpui_kit::test]
fn picking_never_chooses_a_folder_that_couldnt_be_listed(cx: &mut TestAppContext) {
    let root = temp("pick-missing");
    let missing = root.0.join("gone");
    let empty = root.0.join("empty");
    std::fs::create_dir_all(&empty).unwrap();
    init(cx);
    let (view, cx) = cx.add_window_view(|window, cx| {
        ExplorerView::new(
            missing.clone(),
            Task::ready(Vec::new()),
            Backend::Local,
            window,
            cx,
        )
        .picking()
    });
    cx.run_until_parked();
    let picked = Rc::new(RefCell::new(Vec::new()));
    let seen = picked.clone();
    let _subscription = cx.update(|_, cx| {
        cx.subscribe(&view, move |_, event: &ExplorerEvent, _| {
            if let ExplorerEvent::Pick(folder) = event {
                seen.borrow_mut().push(folder.clone());
            }
        })
    });
    let choose = |cx: &mut VisualTestContext| {
        let pick = bounds("explorer-pick", cx).center();
        cx.simulate_click(pick, gpui_kit::Modifiers::none());
        cx.run_until_parked();
        view.update_in(cx, |this, window, cx| this.open_agent(window, cx));
        cx.run_until_parked();
    };

    assert!(view.read_with(cx, |this, _| this.error.is_some()));
    choose(cx);
    assert!(
        picked.borrow().is_empty(),
        "a folder that failed was picked"
    );
    assert!(view.read_with(cx, |this, _| this.error.is_some()));

    load(&view, empty.clone(), cx);
    cx.run_until_parked();
    choose(cx);
    assert_eq!(*picked.borrow(), [empty.clone(), empty]);
}

/// Picking, a folder chosen from its parent's listing is chosen once it
/// lists itself: one that no longer does is shown with its reason and not
/// chosen; one listed empty is chosen.
#[gpui_kit::test]
fn picking_a_folder_from_its_parents_listing_needs_its_own(cx: &mut TestAppContext) {
    let root = temp("pick-child");
    let gone = root.0.join("gone");
    let empty = root.0.join("empty");
    std::fs::create_dir_all(&gone).unwrap();
    std::fs::create_dir_all(&empty).unwrap();
    init(cx);
    let (view, cx) = cx.add_window_view(|window, cx| {
        ExplorerView::new(
            root.0.clone(),
            Task::ready(Vec::new()),
            Backend::Local,
            window,
            cx,
        )
        .picking()
    });
    cx.run_until_parked();
    let picked = Rc::new(RefCell::new(Vec::new()));
    let seen = picked.clone();
    let _subscription = cx.update(|_, cx| {
        cx.subscribe(&view, move |_, event: &ExplorerEvent, _| {
            if let ExplorerEvent::Pick(folder) = event {
                seen.borrow_mut().push(folder.clone());
            }
        })
    });
    // Listed as a folder, then gone before it is chosen.
    std::fs::remove_dir(&gone).unwrap();
    let choose = |name: &str, cx: &mut VisualTestContext| {
        view.update(cx, |this, _| {
            let at = this.shown.iter().position(|e| e.name == name).unwrap();
            this.selected = this.recent_shown + at;
        });
        view.update_in(cx, |this, window, cx| this.open_agent(window, cx));
        cx.run_until_parked();
    };

    choose("gone", cx);
    assert!(
        picked.borrow().is_empty(),
        "a folder that failed was picked"
    );
    assert_eq!(dir(&view, cx), gone);
    assert!(view.read_with(cx, |this, _| this.error.is_some()));

    load(&view, root.0.clone(), cx);
    cx.run_until_parked();
    choose("empty", cx);
    assert_eq!(*picked.borrow(), [empty]);
}

/// On another machine a name is joined with `/` whatever this computer
/// uses, a backslash staying part of it; up from a Windows server's folder
/// at its drive's root goes to that root, not to the bare drive.
#[gpui_kit::test]
fn a_remote_folder_keeps_its_own_path_format(cx: &mut TestAppContext) {
    init(cx);
    let (view, cx) = cx.add_window_view(|window, cx| {
        ExplorerView::remote("box".into(), "box".into(), None, window, cx).picking()
    });
    cx.run_until_parked();
    let listed = |dir: &str, names: &[&str], cx: &mut VisualTestContext| {
        let entries = names
            .iter()
            .map(|name| gentle_core::explorer::Entry {
                name: name.to_string(),
                is_dir: true,
            })
            .collect();
        view.update_in(cx, |this, window, cx| {
            this.show(
                PathBuf::from(dir),
                Ok((entries, HashSet::new())),
                None,
                window,
                cx,
            )
        });
    };

    listed("/srv", &[r"a\b"], cx);
    let target = view.read_with(cx, |this, _| this.target()).unwrap();
    assert_eq!(super::remote_path(&target), r"/srv/a\b");

    listed("C:/Users", &["me"], cx);
    view.update_in(cx, |this, window, cx| this.go_up(window, cx));
    cx.run_until_parked();
    assert_eq!(super::remote_path(&dir(&view, cx)), "C:/");

    // A Windows server's folder reported with backslashes goes up too.
    listed(r"C:\Users\me", &[], cx);
    view.update_in(cx, |this, window, cx| this.go_up(window, cx));
    cx.run_until_parked();
    assert_eq!(super::remote_path(&dir(&view, cx)), "C:/Users");
}

/// Picking, a folder chosen from its parent's listing is the one its own
/// listing names, as Pick on the folder shown is: another machine lists a
/// link as the folder it leads to, where its sessions say they run.
#[gpui_kit::test]
fn picking_a_link_on_another_machine_chooses_the_folder_it_lists(cx: &mut TestAppContext) {
    init(cx);
    let (view, cx) = cx.add_window_view(|window, cx| {
        ExplorerView::remote("box".into(), "box".into(), None, window, cx).picking()
    });
    cx.run_until_parked();
    let picked = Rc::new(RefCell::new(Vec::new()));
    let seen = picked.clone();
    let _subscription = cx.update(|_, cx| {
        cx.subscribe(&view, move |_, event: &ExplorerEvent, _| {
            if let ExplorerEvent::Pick(folder) = event {
                seen.borrow_mut().push(folder.clone());
            }
        })
    });
    view.update_in(cx, |this, window, cx| {
        let link = gentle_core::explorer::Entry {
            name: "current".into(),
            is_dir: true,
        };
        let listed = |dir: &str, entries| (PathBuf::from(dir), Ok((entries, HashSet::new())));
        let (dir, read) = listed("/srv", vec![link]);
        this.show(dir, read, None, window, cx);
        this.open_agent(window, cx);
        // The machine's answer to listing `/srv/current`.
        let (dir, read) = listed("/srv/releases/7", Vec::new());
        this.show(dir, read, None, window, cx);
    });
    cx.run_until_parked();
    assert_eq!(*picked.borrow(), [PathBuf::from("/srv/releases/7")]);
}

/// A folder of another machine named `\` isn't the one holding it, though
/// a Windows computer compares both paths as equal: it is listed first too.
#[gpui_kit::test]
fn picking_a_remote_folder_named_as_a_separator_lists_it_first(cx: &mut TestAppContext) {
    init(cx);
    let (view, cx) = cx.add_window_view(|window, cx| {
        ExplorerView::remote("box".into(), "box".into(), None, window, cx).picking()
    });
    cx.run_until_parked();
    view.update_in(cx, |this, window, cx| {
        let entries = vec![gentle_core::explorer::Entry {
            name: r"\".into(),
            is_dir: true,
        }];
        let read = Ok((entries, HashSet::new()));
        this.show(PathBuf::from("/srv"), read, None, window, cx);
        this.open_agent(window, cx);
        assert!(this.pick_listed, "picked without its own listing");
    });
}

/// Picking, a folder waiting on its own listing to be chosen isn't once the
/// picker closes (Esc), nor once another folder is chosen first (Pick).
#[gpui_kit::test]
fn a_pick_waiting_on_its_listing_ends_with_close_or_another_pick(cx: &mut TestAppContext) {
    let root = temp("pick-pending");
    std::fs::create_dir_all(root.0.join("child")).unwrap();
    init(cx);
    let (view, cx) = cx.add_window_view(|window, cx| {
        ExplorerView::new(
            root.0.clone(),
            Task::ready(Vec::new()),
            Backend::Local,
            window,
            cx,
        )
        .picking()
    });
    cx.run_until_parked();
    let picked = Rc::new(RefCell::new(Vec::new()));
    let seen = picked.clone();
    let _subscription = cx.update(|_, cx| {
        cx.subscribe(&view, move |_, event: &ExplorerEvent, _| {
            if let ExplorerEvent::Pick(folder) = event {
                seen.borrow_mut().push(folder.clone());
            }
        })
    });
    // The child chosen: its listing is asked for, not answered yet.
    let choose_child = |cx: &mut VisualTestContext| {
        view.update(cx, |this, _| {
            let at = this.shown.iter().position(|e| e.name == "child").unwrap();
            this.selected = this.recent_shown + at;
        });
        view.update_in(cx, |this, window, cx| this.open_agent(window, cx));
    };

    choose_child(cx);
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(picked.borrow().is_empty(), "picked after the picker closed");

    load(&view, root.0.clone(), cx);
    cx.run_until_parked();
    // Pick clicked on the folder shown while the child's listing is out
    // (between press and release, as no listing runs then).
    let pick = bounds("explorer-pick", cx).center();
    let none = gpui_kit::Modifiers::none();
    cx.simulate_mouse_down(pick, gpui_kit::MouseButton::Left, none);
    choose_child(cx);
    cx.simulate_mouse_up(pick, gpui_kit::MouseButton::Left, none);
    cx.run_until_parked();
    assert_eq!(*picked.borrow(), std::slice::from_ref(&root.0));
}
