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

pub fn set_chosen(app: Option<&'static TerminalApp>, cx: &mut App) {
    cx.set_global(Choice { app });
    if let Some(path) = crate::shared::themes::store_path()
        && let Err(err) =
            crate::shared::themes::write_key(&path, KEY, terminal_apps::choice_json(app))
    {
        eprintln!("gentle-shell-gpui: could not save the terminal application: {err}");
    }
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

/// Open `folder` in [`resolve`]'s application among the ones last [`store`]d,
/// answering its name.
pub fn open_discovered(folder: &Path, cx: &App) -> anyhow::Result<&'static str> {
    let found = discovered(cx).unwrap_or_default();
    open(&found, folder, cx)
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
}
