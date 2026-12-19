//! The command key on Linux (Configuration › Keyboard): Ctrl or Super for
//! the app's own shortcuts, saved in the app's `settings.json`
//! (`gentle_core::command_key::SETTINGS_KEY`), with the desktop whose
//! reserved Super chords stay on Ctrl. ⌘ on a Mac and Ctrl on Windows,
//! whatever the file says.

use gentle_core::command_key::{CommandKey, Desktop, SETTINGS_KEY};
use gpui_kit::{App, Global};

#[derive(Clone, Copy)]
struct CommandKeyChoice {
    key: CommandKey,
    desktop: Desktop,
}

impl Global for CommandKeyChoice {}

/// The system the app runs on; on Linux, the session's desktop.
fn this_desktop() -> Desktop {
    if cfg!(target_os = "macos") {
        Desktop::Mac
    } else if cfg!(windows) {
        Desktop::Windows
    } else {
        Desktop::linux(std::env::var("XDG_CURRENT_DESKTOP").ok().as_deref())
    }
}

/// Read the saved choice into a global; before the keymap is bound. Only
/// Linux reads it: elsewhere the command key is not a choice.
pub fn init(cx: &mut App) {
    let desktop = this_desktop();
    let key = if desktop.chooses_command_key() {
        crate::shared::themes::store_path()
            .and_then(|path| crate::shared::themes::read_key(&path, SETTINGS_KEY))
            .map(|value| CommandKey::from_json(&value))
            .unwrap_or_default()
    } else {
        CommandKey::Ctrl
    };
    cx.set_global(CommandKeyChoice { key, desktop });
}

/// The command key and the desktop, as the keymap binds them. Without
/// [`init`] (tests): Ctrl on this system.
pub fn current(cx: &App) -> (CommandKey, Desktop) {
    cx.try_global::<CommandKeyChoice>().map_or_else(
        || (CommandKey::Ctrl, this_desktop()),
        |c| (c.key, c.desktop),
    )
}

/// The choice and desktop for a test, without writing the user's settings.
#[cfg(all(test, not(target_os = "macos")))]
pub fn set_for_test(key: CommandKey, desktop: Desktop, cx: &mut App) {
    cx.set_global(CommandKeyChoice { key, desktop });
}

/// Choose and save the command key, then bind the keymap again (from the
/// keymap read last, no disk) so the shortcuts move at once.
pub fn set(key: CommandKey, cx: &mut App) {
    let desktop = current(cx).1;
    cx.set_global(CommandKeyChoice { key, desktop });
    if let Some(path) = crate::shared::themes::store_path()
        && let Err(err) = crate::shared::themes::write_key(&path, SETTINGS_KEY, key.to_json())
    {
        eprintln!("gentle-shell-gpui: could not save the command key: {err}");
    }
    crate::app::rebind_keys(cx);
    cx.refresh_windows();
}
