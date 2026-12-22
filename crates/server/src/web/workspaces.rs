//! The host's saved workspaces for the phone. Where the desktop app keeps
//! them it stays their only writer, and the phone's changes are guarded
//! operations on its running window; a host without the app has this server
//! keep them, in `workspaces.json` in its state folder.

use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::{env, fs};

use anyhow::{Context as _, Result, ensure};
use pi_rpc::workspace_ipc::{
    self, Create, CreateOutcome, Rename, RenameOutcome, SelectedWorkspace,
};
use serde_json::{Value, json};

use super::{Answer, Request};

/// The desktop's catalog in its data folder, and this server's in its state.
const FILE: &str = "workspaces.json";
const UNAVAILABLE: &str = "workspace catalog is unavailable";
/// This server's own workspaces failed, not the desktop app's. The phone
/// tells them apart by this text: keep in sync with `OWN_CATALOG_FAILED` in
/// `web/app.js`.
const OWN_UNAVAILABLE: &str =
    "the server keeps the workspaces here and could not read or save them";

fn desktop_dir() -> Option<PathBuf> {
    let var = |name| env::var_os(name).filter(|value| !value.is_empty());
    if let Some(dir) = var("GENTLE_SHELL_GPUI_DATA_DIR") {
        return Some(dir.into());
    }
    // An isolated server must not read the regular desktop's data.
    if var("GENTLE_SHELL_SERVER_DIR").is_some() {
        return None;
    }
    // Same platform data directory as Desktop, not the server's state folder.
    let data = if cfg!(target_os = "macos") {
        env::home_dir()?.join("Library/Application Support")
    } else if cfg!(windows) {
        PathBuf::from(var("APPDATA")?)
    } else {
        match var("XDG_DATA_HOME").map(PathBuf::from) {
            Some(dir) if dir.is_absolute() => dir,
            _ => env::home_dir()?.join(".local/share"),
        }
    };
    Some(data.join("gentle-shell-gpui"))
}

/// The desktop's data folder when the app keeps workspaces on this host,
/// whether or not it is running and can be read; `None` on a host without
/// the app, whose workspaces this server keeps itself. An app opened before
/// it saved any has left its instance file.
fn desktop() -> Option<PathBuf> {
    desktop_dir().filter(|dir| {
        [FILE, workspace_ipc::INSTANCE_FILE]
            .iter()
            .any(|file| exists(&dir.join(file)))
    })
}

/// Only a file known to be missing is: one that can't be looked at is there.
fn exists(path: &Path) -> bool {
    !fs::symlink_metadata(path).is_err_and(|error| error.kind() == ErrorKind::NotFound)
}

/// The workspaces saved in the file at `path`, each with its color.
fn read(path: &Path) -> Result<Vec<(SelectedWorkspace, &'static str)>> {
    let shown = path.display();
    let unreadable = || format!("could not read {shown}");
    let metadata = fs::metadata(path).with_context(unreadable)?;
    ensure!(metadata.is_file(), "{shown} is not a file");
    let bytes = fs::read(path).with_context(unreadable)?;
    let saved: Value =
        serde_json::from_slice(&bytes).with_context(|| format!("{shown} is not valid JSON"))?;
    saved["workspaces"]
        .as_array()
        .with_context(|| format!("{shown} is not a list of workspaces"))?
        .iter()
        .map(|workspace| {
            let root = workspace["root"].as_str()?.to_owned();
            let name = workspace["name"].as_str()?.to_owned();
            let color = color(&name, workspace["badge"]["color"].as_str());
            Some((SelectedWorkspace { name, root }, color))
        })
        .collect::<Option<Vec<_>>>()
        .with_context(|| format!("{shown} has a workspace without a name and a root"))
}

/// This server's own workspaces could not be `done` ("read", "save"): the
/// log says why, the phone only whose they are.
fn own_failed(done: &str, error: &anyhow::Error) -> (u16, String) {
    eprintln!("could not {done} the workspaces: {error:#}");
    (503, OWN_UNAVAILABLE.into())
}

/// This server's own workspaces, in its state folder `state`; none before
/// the first is saved.
fn read_own(state: &Path) -> Result<Vec<(SelectedWorkspace, &'static str)>, (u16, String)> {
    let path = state.join(FILE);
    if exists(&path) {
        read(&path).map_err(|error| own_failed("read", &error))
    } else {
        Ok(Vec::new())
    }
}

/// Change this server's own workspaces with `change`, which says whether
/// there is something to save. One at a time, so none loses another's.
/// `None`, with nothing changed, if the app came to keep them meanwhile.
fn change_own<T>(
    state: &Path,
    change: impl FnOnce(&mut Vec<SelectedWorkspace>) -> Result<(T, bool), (u16, String)>,
) -> Result<Option<T>, (u16, String)> {
    static CHANGING: Mutex<()> = Mutex::new(());
    let _changing = CHANGING.lock().unwrap();
    if desktop().is_some() {
        return Ok(None);
    }
    let mut saved = read_own(state)?.into_iter().map(|(row, _)| row).collect();
    let (changed, save) = change(&mut saved)?;
    if save {
        let text = json!({ "workspaces": saved }).to_string();
        crate::saved::write_private(&state.join(FILE), &text)
            .map_err(|error| own_failed("save", &error))?;
    }
    Ok(Some(changed))
}

pub(super) fn catalog(state: &Path) -> Answer {
    let (owner, saved) = match desktop() {
        Some(dir) => {
            let saved = read(&dir.join(FILE)).map_err(|_| (503, UNAVAILABLE.into()))?;
            ("desktop", saved)
        }
        None => ("server", read_own(state)?),
    };
    let workspaces: Vec<_> = saved
        .into_iter()
        .map(|(SelectedWorkspace { name, root }, color)| {
            let mut row = json!({ "root": root, "name": name, "color": color });
            // Sessions report their canonical folder, not a symlink to it.
            if let Ok(cwd) = dunce::canonicalize(&root)
                && let Some(cwd) = cwd.to_str().filter(|cwd| *cwd != root)
            {
                row["cwd"] = json!(cwd);
            }
            row
        })
        .collect();
    Ok(json!({ "owner": owner, "workspaces": workspaces }))
}

pub(super) fn rename(state: &Path, request: &Request) -> Answer {
    let invalid = || (400, "invalid workspace rename".into());
    // There is no remote machine selector for a Desktop workspace.
    if !request.query.is_empty() {
        return Err(invalid());
    }
    let rename = serde_json::from_slice::<Rename>(&request.body).map_err(|_| invalid())?;
    let Some(desktop) = desktop() else {
        if !valid_name(&rename.new_name) {
            return Err(invalid());
        }
        return change_own(state, |saved| {
            let index = saved
                .iter()
                .position(|row| row.name == rename.name && row.root == rename.root);
            let taken = saved.iter().enumerate().any(|(at, row)| {
                Some(at) != index && row.name.eq_ignore_ascii_case(&rename.new_name)
            });
            let Some(index) = index.filter(|_| !taken) else {
                let why = "workspace rename conflicts with the saved workspaces";
                return Err((409, why.into()));
            };
            saved[index].name = rename.new_name;
            Ok((json!({"ok": true}), true))
        })
        .transpose()
        .unwrap_or_else(|| self::rename(state, request));
    };
    match workspace_ipc::rename(&desktop, rename) {
        RenameOutcome::Renamed => Ok(json!({"ok": true})),
        RenameOutcome::Invalid => Err(invalid()),
        RenameOutcome::Conflict => {
            Err((409, "workspace rename conflicts with Desktop state".into()))
        }
        RenameOutcome::Unavailable => {
            Err((503, "Desktop is unavailable for workspace rename".into()))
        }
        RenameOutcome::Unknown => Err((504, "workspace rename outcome is unknown".into())),
    }
}

pub(super) fn create(state: &Path, request: &Request) -> Answer {
    let invalid = || (400, "invalid workspace creation".into());
    if !request.query.is_empty() {
        return Err(invalid());
    }
    let create = serde_json::from_slice::<Create>(&request.body).map_err(|_| invalid())?;
    let Some(desktop) = desktop() else {
        let Create::Folder { root } = create else {
            // No focused folder to give the name to.
            let why = "without the desktop app a workspace needs a folder";
            return Err((409, why.into()));
        };
        let root = PathBuf::from(root);
        if !root.is_absolute() || !root.is_dir() {
            return Err(invalid());
        }
        let root = dunce::canonicalize(&root).map_err(|_| invalid())?;
        let root = root.to_str().ok_or_else(invalid)?;
        return change_own(state, |saved| {
            if let Some(row) = saved.iter().find(|row| row.root == root) {
                return Ok((json!(row), false));
            }
            let row = SelectedWorkspace {
                name: free_name(saved, root),
                root: root.to_owned(),
            };
            let created = json!(row);
            saved.push(row);
            Ok((created, true))
        })
        .transpose()
        .unwrap_or_else(|| self::create(state, request));
    };
    match workspace_ipc::create(&desktop, create) {
        CreateOutcome::Selected(selected) => Ok(json!(selected)),
        CreateOutcome::Invalid => Err(invalid()),
        CreateOutcome::Conflict => Err((
            409,
            "workspace creation conflicts with Desktop state".into(),
        )),
        CreateOutcome::Unavailable => {
            Err((503, "Desktop is unavailable for workspace creation".into()))
        }
        CreateOutcome::Unknown => Err((504, "workspace creation outcome is unknown".into())),
    }
}

/// Keep in sync with Desktop's `workspace_commands::valid_name`.
fn valid_name(name: &str) -> bool {
    !name.is_empty() && name == name.trim() && !name.chars().any(char::is_control)
}

/// The name of the folder `root`, numbered when `saved` has it already.
/// Keep in sync with Desktop's `workspaces::unique_name`.
fn free_name(saved: &[SelectedWorkspace], root: &str) -> String {
    let folder = Path::new(root).file_name().and_then(|name| name.to_str());
    let base = match folder.unwrap_or(root).trim() {
        "" => "workspace",
        base => base,
    };
    let free = |name: &String| !saved.iter().any(|row| row.name.eq_ignore_ascii_case(name));
    std::iter::once(base.to_owned())
        .chain((2..).map(|n: u32| format!("{base} {n}")))
        .find(free)
        .expect("an unused name")
}

fn color(name: &str, chosen: Option<&str>) -> &'static str {
    // Keep the order and the name hash in sync with Desktop's BadgeColor.
    const COLORS: [&str; 8] = [
        "accent",
        "info",
        "teal",
        "success",
        "champagne",
        "warning",
        "danger",
        "purple",
    ];
    if let Some(role) = COLORS.into_iter().find(|role| Some(*role) == chosen) {
        return role;
    }
    let hash = name.bytes().fold(5381u32, |hash, byte| {
        hash.wrapping_mul(33) ^ u32::from(byte)
    });
    COLORS[hash as usize % COLORS.len()]
}
