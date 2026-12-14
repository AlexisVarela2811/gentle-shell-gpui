//! The terminal application a folder opens in ("Open in terminal"): the one
//! the user picked in Configuration → Where agents run (the app's
//! `settings.json` key [`KEY`]), or the first one found here. The
//! applications themselves are `gentle_core::terminal_apps`; what is
//! installed, `platform::terminal_apps`.

use std::path::Path;
use std::rc::Rc;

use gentle_core::terminal_apps::{self, KEY, TerminalApp};
use gpui_kit::{App, Global};

use crate::platform::terminal_apps::{self as installed_here, Installed};

#[derive(Clone, Copy, Default)]
struct Choice {
    /// `None`: the first application found here.
    app: Option<&'static TerminalApp>,
}

impl Global for Choice {}

fn read() -> Option<&'static TerminalApp> {
    let path = crate::shared::themes::store_path()?;
    crate::shared::themes::read_key(&path, KEY).and_then(|value| terminal_apps::choice(&value))
}

/// Read the saved choice.
pub fn init(cx: &mut App) {
    cx.set_global(Choice { app: read() });
}

/// The application the user picked; `None` is the first one found here.
pub fn chosen(cx: &App) -> Option<&'static TerminalApp> {
    cx.try_global::<Choice>().and_then(|choice| choice.app)
}

/// Save `app` and make it the chosen application: the write happens first,
/// so a choice that cannot be saved leaves the previous one in place.
pub fn set_chosen(app: Option<&'static TerminalApp>, cx: &mut App) -> std::io::Result<()> {
    let path = crate::shared::themes::store_path();
    set_chosen_at(path.as_deref(), app, cx)
}

fn set_chosen_at(
    path: Option<&Path>,
    app: Option<&'static TerminalApp>,
    cx: &mut App,
) -> std::io::Result<()> {
    let path = path.ok_or_else(|| std::io::Error::other("no data folder"))?;
    crate::shared::themes::write_key(path, KEY, terminal_apps::choice_json(app))?;
    cx.set_global(Choice { app });
    Ok(())
}

/// The terminal applications last found on this computer, shared by the
/// Files tree and Configuration so both resolve the saved choice against
/// the same, current list.
#[derive(Default)]
struct Discovered {
    apps: Option<Rc<Vec<Installed>>>,
}

impl Global for Discovered {}

/// Share the applications found here, replacing the previous list.
pub fn store(found: Vec<Installed>, cx: &mut App) {
    cx.set_global(Discovered {
        apps: Some(Rc::new(found)),
    });
}

/// The applications last [`store`]d, if they have been looked for yet.
pub fn discovered(cx: &App) -> Option<Rc<Vec<Installed>>> {
    cx.try_global::<Discovered>()
        .and_then(|found| found.apps.clone())
}

/// The application a folder opens in: the chosen one while it is installed
/// here, the first one found otherwise.
pub fn resolve(found: &[Installed], cx: &App) -> Option<Installed> {
    let chosen = chosen(cx);
    found
        .iter()
        .find(|installed| Some(installed.app.id) == chosen.map(|app| app.id))
        .or_else(|| found.first())
        .cloned()
}

/// Open `folder` in [`resolve`]'s application, answering its name.
pub fn open(found: &[Installed], folder: &Path, cx: &App) -> anyhow::Result<&'static str> {
    let installed = resolve(found, cx).ok_or_else(|| anyhow::anyhow!("no terminal application"))?;
    installed_here::open(&installed, folder)?;
    Ok(installed.app.name)
}

/// The application a menu names and opens: resolved once, so the name shown
/// and the application a click starts stay the same even if discovery
/// replaces the shared list meanwhile, falling back to the freshly detected
/// list's first application when the saved choice is not there.
#[derive(Clone)]
pub struct MenuTarget {
    installed: Installed,
}

impl MenuTarget {
    pub fn of(found: &[Installed], cx: &App) -> Option<Self> {
        resolve(found, cx).map(|installed| Self { installed })
    }

    pub fn discovered(cx: &App) -> Option<Self> {
        Self::of(&discovered(cx).unwrap_or_default(), cx)
    }

    pub fn name(&self) -> &'static str {
        self.installed.app.name
    }

    pub fn open(&self, folder: &Path, cx: &App) -> anyhow::Result<&'static str> {
        open(std::slice::from_ref(&self.installed), folder, cx)
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use gpui_kit::TestAppContext;

    use super::*;
    use gentle_core::terminal_apps::APPS;

    fn app(id: &str) -> &'static TerminalApp {
        APPS.iter().find(|app| app.id == id).unwrap()
    }

    fn installed(id: &str) -> Installed {
        Installed {
            app: app(id),
            path: PathBuf::from(format!("/usr/bin/{id}")),
        }
    }

    fn ids(found: &[Installed]) -> Vec<&'static str> {
        found.iter().map(|installed| installed.app.id).collect()
    }

    /// The fresh list Configuration shared replaces the one the tree found
    /// when it opened: a newly installed application is resolved, and one
    /// removed is left out so the saved choice falls back.
    #[gpui::test]
    fn a_refreshed_list_replaces_the_one_the_tree_opened_with(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            // The tree found only Hyper when it opened.
            store(vec![installed("hyper")], cx);
            assert_eq!(ids(&discovered(cx).unwrap()), ["hyper"]);
            // The user installed Tabby and picked it in Configuration, whose
            // fresh detection replaced the shared list.
            store(vec![installed("hyper"), installed("tabby")], cx);
            cx.set_global(Choice {
                app: Some(app("tabby")),
            });
            let found = discovered(cx).unwrap();
            assert_eq!(resolve(&found, cx).unwrap().app.id, "tabby");
            // Tabby removed: the fresh list leaves it out and the saved
            // choice falls back to the first one found.
            store(vec![installed("hyper")], cx);
            let found = discovered(cx).unwrap();
            assert_eq!(resolve(&found, cx).unwrap().app.id, "hyper");
        });
    }

    /// A menu entry names and opens the same application even if discovery
    /// replaces the shared list before the click, while a newly resolved menu
    /// still falls back to the freshly detected one.
    #[gpui::test]
    fn a_menu_target_keeps_the_app_it_named_when_the_shared_list_changes(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            store(vec![installed("tabby")], cx);
            cx.set_global(Choice {
                app: Some(app("tabby")),
            });
        });
        let target = cx.update(|cx| MenuTarget::discovered(cx)).unwrap();
        assert_eq!(target.name(), "Tabby");

        // Tabby removed before the click: the list is replaced by Hyper.
        cx.update(|cx| store(vec![installed("hyper")], cx));
        assert_eq!(target.name(), "Tabby", "the menu name stayed");
        assert_eq!(
            target.installed.app.id, "tabby",
            "the menu and its click now disagree on the application"
        );
        assert_eq!(target.installed.path, PathBuf::from("/usr/bin/tabby"));

        // A menu built from the fresh list still falls back to it.
        let fresh = cx.update(|cx| MenuTarget::discovered(cx)).unwrap();
        assert_eq!(fresh.name(), "Hyper");
    }

    /// The Files menu's entry comes from the completed refresh, so a terminal
    /// removed before the refresh is replaced by the fallback for both its
    /// label and its click.
    #[gpui::test]
    fn a_menu_target_is_updated_from_the_completed_refresh(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            store(vec![installed("tabby")], cx);
            cx.set_global(Choice {
                app: Some(app("tabby")),
            });
            assert_eq!(MenuTarget::discovered(cx).unwrap().name(), "Tabby");

            store(vec![installed("hyper")], cx);
            let refreshed = MenuTarget::discovered(cx).unwrap();
            assert_eq!(
                refreshed.name(),
                "Hyper",
                "the refresh replaced the removed terminal with the fallback"
            );
            assert_eq!(
                refreshed.installed.app.id, "hyper",
                "the label and click target still name the same application"
            );
            assert_eq!(ids(&discovered(cx).unwrap()), ["hyper"]);
        });
    }

    /// The last terminal application removed by a completed discovery leaves
    /// no target for the Files menu to name or open, so the menu has no entry
    /// that would open nothing; one found after none gives it a target again.
    #[gpui::test]
    fn a_completed_discovery_with_no_terminal_leaves_no_menu_target(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            store(vec![installed("tabby")], cx);
            assert!(MenuTarget::discovered(cx).is_some());

            store(vec![], cx);
            assert!(
                MenuTarget::discovered(cx).is_none(),
                "the last terminal removed still named a menu target"
            );

            store(vec![installed("hyper")], cx);
            assert_eq!(
                MenuTarget::discovered(cx).unwrap().name(),
                "Hyper",
                "a terminal found after none is offered"
            );
        });
    }

    /// A terminal application choice that cannot be written keeps the
    /// previous one instead of appearing selected.
    #[gpui::test]
    fn a_choice_that_cannot_be_saved_leaves_the_previous_one(cx: &mut TestAppContext) {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "gentle-terminal-app-choice-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");
        std::fs::write(&path, "not json").unwrap();

        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_global(Choice {
                app: Some(app("tabby")),
            });
            assert!(
                set_chosen_at(None, Some(app("hyper")), cx).is_err(),
                "a missing settings path reported success"
            );
            assert_eq!(
                chosen(cx).map(|chosen| chosen.id),
                Some("tabby"),
                "a missing settings path changed the chosen application"
            );
            assert!(
                set_chosen_at(Some(&path), Some(app("hyper")), cx).is_err(),
                "an unwritable settings file reported success"
            );
            assert_eq!(
                chosen(cx).map(|chosen| chosen.id),
                Some("tabby"),
                "a failed write changed the chosen application"
            );
        });

        std::fs::remove_file(&path).unwrap();
        cx.update(|cx| {
            set_chosen_at(Some(&path), Some(app("hyper")), cx).unwrap();
            assert_eq!(chosen(cx).map(|chosen| chosen.id), Some("hyper"));
        });
        let saved = crate::shared::themes::read_key(&path, KEY).unwrap();
        assert_eq!(saved, serde_json::json!("hyper"));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
