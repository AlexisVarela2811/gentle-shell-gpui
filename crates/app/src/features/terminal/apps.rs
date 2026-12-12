//! The terminal application a folder opens in ("Open in terminal"): the one
//! the user picked in Configuration → Where agents run (the app's
//! `settings.json` key [`KEY`]), or the first one found here. The
//! applications themselves are `gentle_core::terminal_apps`; what is
//! installed, `platform::terminal_apps`.

use std::path::Path;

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
