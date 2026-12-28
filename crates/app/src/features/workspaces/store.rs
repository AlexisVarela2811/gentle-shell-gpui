//! Reading and writing `workspaces.json` under the user's data dir.

use std::path::{Path, PathBuf};

use serde_json::Value;

use super::{SavedPane, SavedState};

fn file_path() -> Option<PathBuf> {
    crate::shared::data_dir::app().map(|dir| dir.join("workspaces.json"))
}

/// The saved list; empty when there is none or it can't be read. Folders a
/// build before #199 saved inside gentle-ai's managed install come back at
/// the profile, where a launch inside the install opens now
/// ([`super::heal_installed_roots`], `cli::default_cwd`).
pub fn load() -> SavedState {
    let mut state = file_path()
        .and_then(|path| load_from(&path))
        .unwrap_or_default();
    if let (Some(install), Some(home)) = (pi_rpc::managed_install_root(), dirs::home_dir()) {
        super::heal_installed_roots(&mut state, &install, &home, cfg!(windows));
    }
    state
}

/// The saved list. Panes this build can't restore (a kind from a newer
/// build, say) are dropped, keeping every workspace and tab around them. A
/// file that still doesn't read is copied aside before the list starts
/// empty, since the next save replaces it.
pub(super) fn load_from(path: &Path) -> Option<SavedState> {
    let text = std::fs::read_to_string(path).ok()?;
    if let Ok(state) = serde_json::from_str(&text) {
        return Some(state);
    }
    let lenient = serde_json::from_str::<Value>(&text)
        .ok()
        .map(drop_unknown_panes)
        .and_then(|value| serde_json::from_value(value).ok());
    if lenient.is_none() {
        let _ = std::fs::copy(path, path.with_extension("json.unreadable"));
    }
    lenient
}

/// `state` without the panes that don't read as a [`SavedPane`]: a split
/// keeps its other side, a tab left without panes goes, and the focused
/// pane and active tab fall back to the first.
fn drop_unknown_panes(mut state: Value) -> Value {
    let Some(workspaces) = state.get_mut("workspaces").and_then(Value::as_array_mut) else {
        return state;
    };
    for workspace in workspaces {
        let Some(tabs) = workspace.get_mut("tabs").and_then(Value::as_array_mut) else {
            continue;
        };
        let before = tabs.len();
        tabs.retain_mut(
            |tab| match tab.get_mut("layout").map(Value::take).and_then(prune) {
                Some((layout, changed)) => {
                    tab["layout"] = layout;
                    if changed {
                        tab["focused"] = 0.into();
                    }
                    true
                }
                None => false,
            },
        );
        if tabs.len() != before {
            workspace["active_tab"] = 0.into();
        }
    }
    state
}

/// A layout without its unreadable leaves, and whether any went; `None`
/// when none is left.
fn prune(node: Value) -> Option<(Value, bool)> {
    if let Some(leaf) = node.get("leaf") {
        return serde_json::from_value::<SavedPane>(leaf.clone())
            .is_ok()
            .then_some((node, false));
    }
    let split = node.get("split")?;
    let first = split.get("first").cloned().and_then(prune);
    let second = split.get("second").cloned().and_then(prune);
    match (first, second) {
        (Some((first, a)), Some((second, b))) => {
            let mut node = node;
            node["split"]["first"] = first;
            node["split"]["second"] = second;
            Some((node, a || b))
        }
        (Some((only, _)), None) | (None, Some((only, _))) => Some((only, true)),
        (None, None) => None,
    }
}

pub fn save(state: &SavedState) -> std::io::Result<()> {
    match file_path() {
        Some(path) => save_to(&path, state),
        None => Ok(()),
    }
}

/// Where the images of the messages in `SavedState::command_center` are, apart
/// from the list: it is written often, and they can be large.
fn images_dir() -> Option<PathBuf> {
    crate::shared::data_dir::app().map(|dir| dir.join("command-center"))
}

/// Keep an image's `bytes` as `name`, which says what they are, for its owner
/// alone to read: one already kept, whole, isn't written again. Whether there
/// was none by that name.
pub fn save_image(name: &str, bytes: &[u8]) -> std::io::Result<bool> {
    use std::io::Write as _;
    let Some(dir) = images_dir() else {
        return Ok(false);
    };
    let path = dir.join(name);
    let there = std::fs::read(&path).ok();
    if there.as_deref() == Some(bytes) {
        return Ok(false);
    }
    std::fs::create_dir_all(&dir)?;
    let tmp = path.with_extension("tmp");
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let written = options
        .open(&tmp)
        .and_then(|mut file| file.write_all(bytes))
        .and_then(|()| std::fs::rename(&tmp, path));
    if written.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    written.map(|()| there.is_none())
}

/// The bytes kept as `name`, if they are there.
pub fn load_image(name: &str) -> Option<Vec<u8>> {
    std::fs::read(images_dir()?.join(name)).ok()
}

/// Drop the image kept as `name`. Whether it is gone, also when it already was.
pub fn remove_image(name: &str) -> bool {
    let Some(dir) = images_dir() else {
        return true;
    };
    match std::fs::remove_file(dir.join(name)) {
        Ok(()) => true,
        Err(err) => err.kind() == std::io::ErrorKind::NotFound,
    }
}

/// Written to a sibling and renamed over, so a crash mid-write keeps the old list.
pub(super) fn save_to(path: &Path, state: &SavedState) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let json = serde_json::to_string_pretty(state).map_err(std::io::Error::other)?;
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, json)?;
    std::fs::rename(&tmp, path)
}
