//! Whether a project's own settings load in its agent. They can run commands
//! on this computer, and an agent driven from here asks nobody, so they load
//! only in a folder the user trusts: by what Gentle Shell (Pi) has saved, or
//! else by their answer to our question. When in doubt, they don't.

use std::fs::File;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, anyhow, ensure};
use serde_json::{Map, Value};

use super::{Answer, Dialog, Spec};
use crate::remote::write_private;

/// Our answers, beside the folder of the sessions: `{"FOLDER": true|false}`
/// with canonical folders, as Pi's own `trust.json`.
const ANSWERS: &str = "trusted-folders.json";
const TRUST: &str = "Trust";
const DO_NOT_TRUST: &str = "Don't trust";
/// The same, for an agent that can't start without the settings.
const OPEN: &str = "Trust and open";
const DO_NOT_OPEN: &str = "Don't open";

pub(super) enum Trust {
    /// The project's settings load.
    Load,
    /// They don't, with what to tell the user when there were any.
    LeaveOut(Option<String>),
    /// Only the user can say.
    Ask,
}

/// Whether the settings of the project in `cwd` load in the agent of `spec`.
pub(super) fn decide(spec: &Spec, cwd: &Path, sessions: &Path) -> Trust {
    match known(cwd, &sessions.with_file_name(ANSWERS)) {
        Ok(Some(true)) => Trust::Load,
        _ if !(spec.has_project_settings)(cwd) => Trust::LeaveOut(None),
        // Without a yes it can't open at all, so a no is never the last word.
        _ if !spec.leaves_settings_out => Trust::Ask,
        Ok(Some(false)) => Trust::LeaveOut(Some(left_out(spec))),
        Ok(None) => Trust::Ask,
        Err(error) => Trust::LeaveOut(Some(format!("{} {error:#}", left_out(spec)))),
    }
}

/// Whether the user said that they trust the folder.
pub(super) fn is_trusted(cwd: &Path, sessions: &Path) -> bool {
    matches!(
        known(cwd, &sessions.with_file_name(ANSWERS)),
        Ok(Some(true))
    )
}

pub(super) fn left_out(spec: &Spec) -> String {
    let name = spec.name;
    format!("This project's own {name} settings were left out: the folder isn't trusted.")
}

/// Why an agent that can't leave the settings out didn't start.
pub(super) fn not_opened(spec: &Spec) -> String {
    let name = spec.name;
    format!(
        "{name} wasn't opened: this folder isn't trusted, and {name} can't leave its settings out."
    )
}

/// Why a message didn't go to an agent that was open already.
pub(super) fn not_sent(spec: &Spec) -> String {
    let name = spec.name;
    format!(
        "Nothing was sent to {name}: this folder now has its own {name} settings, which can run \
         commands on this computer, and it isn't trusted."
    )
}

pub(super) fn question(spec: &Spec, cwd: &Path) -> Dialog {
    let name = spec.name;
    let mut title = format!(
        "Trust this folder? It has its own {name} settings, which can run commands on this \
         computer."
    );
    let mut options = [TRUST, DO_NOT_TRUST];
    if !spec.leaves_settings_out {
        title +=
            &format!(" {name} can't leave them out, so it only opens if you trust the folder.");
        options = [OPEN, DO_NOT_OPEN];
    }
    Dialog::Select {
        title: format!("{title}\n{}", cwd.display()),
        options: options.map(String::from).into(),
    }
}

/// What the user said; none when they dismissed the question.
pub(super) fn answer(answer: &Answer) -> Option<bool> {
    match answer {
        Answer::Value(value) if value == TRUST || value == OPEN => Some(true),
        Answer::Value(value) if value == DO_NOT_TRUST || value == DO_NOT_OPEN => Some(false),
        _ => None,
    }
}

/// Keeps the user's answer for `cwd`. Other sessions can be keeping theirs.
pub(super) fn remember(cwd: &Path, sessions: &Path, trusted: bool) -> Result<()> {
    let folder = canonical(cwd)?;
    let folder = folder
        .to_str()
        .ok_or_else(|| anyhow!("The folder's name isn't text"))?;
    let dir = sessions
        .parent()
        .ok_or_else(|| anyhow!("There is nowhere to keep it"))?;
    std::fs::create_dir_all(dir).with_context(|| format!("Couldn't create {}", dir.display()))?;
    // The system lets go of it when the file is dropped, or this process ends.
    let _held = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join("trusted-folders.lock"))
        .and_then(|file| file.lock().map(|()| file))
        .context("Couldn't lock the trusted folders")?;
    let mut answers = read(&dir.join(ANSWERS))?;
    answers.retain(|known, _| key(known, cfg!(windows)) != key(folder, cfg!(windows)));
    answers.insert(folder.into(), trusted.into());
    let text = format!("{:#}\n", Value::Object(answers));
    write_private(dir, ANSWERS, text.as_bytes())
        .with_context(|| format!("Couldn't write {}", dir.join(ANSWERS).display()))
}

/// What is decided for `cwd`, if anything. An error when a file that could
/// say no can't be read.
fn known(cwd: &Path, answers: &Path) -> Result<Option<bool>> {
    let folder = canonical(cwd)?;
    let agent = crate::resolve_homes().agent;
    let pis = read(&agent.join("trust.json"))?;
    // As in Pi, the closest folder it knows.
    if let Some(trusted) = folder.ancestors().find_map(|dir| said_of(&pis, dir)) {
        return Ok(Some(trusted));
    }
    let default = default_trust(&agent);
    if default.as_deref() == Some("always") {
        return Ok(Some(true));
    }
    let ours = said_of(&read(answers)?, &folder);
    // Pi asks nobody then.
    Ok(ours.or((default.as_deref() == Some("never")).then_some(false)))
}

/// Pi's `defaultProjectTrust`.
fn default_trust(agent: &Path) -> Option<String> {
    let settings = settings(agent)?;
    settings["defaultProjectTrust"].as_str().map(Into::into)
}

/// The user's own settings of Pi. A file that can't be read says nothing.
pub(super) fn settings(agent: &Path) -> Option<Value> {
    let text = std::fs::read_to_string(agent.join("settings.json")).ok()?;
    serde_json::from_str(without_bom(&text)).ok()
}

/// The folders in `file`, whole or not at all; none when there is no file.
fn read(file: &Path) -> Result<Map<String, Value>> {
    let text = match std::fs::read_to_string(file) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Map::new()),
        Err(error) => {
            return Err(error).with_context(|| format!("Couldn't read {}", file.display()));
        }
    };
    let damaged = || format!("{} is damaged", file.display());
    let folders: Map<String, Value> =
        serde_json::from_str(without_bom(&text)).with_context(damaged)?;
    let whole = folders.values().all(|v| v.is_boolean() || v.is_null());
    ensure!(whole, damaged());
    Ok(folders)
}

pub(super) fn without_bom(text: &str) -> &str {
    text.strip_prefix('\u{feff}').unwrap_or(text)
}

/// What `folders` says of `dir`. Windows can have it twice, in other cases:
/// then a no wins.
fn said_of(folders: &Map<String, Value>, dir: &Path) -> Option<bool> {
    let dir = key(dir.to_str()?, cfg!(windows));
    let said = folders
        .iter()
        .filter(|(folder, _)| key(folder, cfg!(windows)) == dir);
    said.filter_map(|(_, trusted)| trusted.as_bool()).min()
}

fn canonical(cwd: &Path) -> Result<PathBuf> {
    dunce::canonicalize(cwd).with_context(|| format!("Couldn't open {}", cwd.display()))
}

/// `path` to compare with others: Windows ignores the case, takes both
/// slashes, and has a longer form (`\\?\`) of each path.
fn key(path: &str, windows: bool) -> String {
    let (path, slash) = if windows {
        let path = path.replace('/', "\\").to_lowercase();
        let path = match path.strip_prefix(r"\\?\unc\") {
            Some(share) => format!(r"\\{share}"),
            None => path.strip_prefix(r"\\?\").unwrap_or(&path).into(),
        };
        (path, '\\')
    } else {
        (path.into(), '/')
    };
    match path.trim_end_matches(slash) {
        // The root of the system, not a name that is empty.
        "" => path,
        trimmed => trimmed.into(),
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use gentle_core::locale::Catalog;

    use super::super::{agy, claude};
    use super::{Dialog, key, question};

    /// The app knows the question by the English of its catalog, to show it in
    /// the user's language (`session/view/dialogs.rs`).
    #[test]
    fn the_question_is_the_one_of_the_catalog() {
        let catalog = Catalog::builtin();
        for (spec, options) in [
            (claude::SPEC, ["session.trust.yes", "session.trust.no"]),
            (
                agy::SPEC,
                ["session.trust.open", "session.trust.do_not_open"],
            ),
        ] {
            let text = |key| catalog.text("en", key).replace("{agent}", spec.name);
            let mut title = text("session.trust.asks");
            if !spec.leaves_settings_out {
                title += &format!(" {}", text("session.trust.only"));
            }
            let Dialog::Select {
                title: asked,
                options: given,
            } = question(&spec, Path::new("/repo"))
            else {
                panic!("it isn't a list");
            };
            assert_eq!(asked, format!("{title}\n/repo"));
            assert_eq!(given, options.map(text));
        }
    }

    #[test]
    fn a_folder_has_one_key_however_it_is_written() {
        for (path, windows, expected) in [
            (r"C:\Users\Ana\Code", true, r"c:\users\ana\code"),
            (r"\\?\C:\Users\Ana\Code", true, r"c:\users\ana\code"),
            ("c:/users/ana/code/", true, r"c:\users\ana\code"),
            (r"\\?\UNC\Server\Share\x", true, r"\\server\share\x"),
            (r"\\server\share\x", true, r"\\server\share\x"),
            (r"C:\", true, "c:"),
            ("/home/Ana/", false, "/home/Ana"),
            (r"/home/a\b", false, r"/home/a\b"),
            ("/", false, "/"),
            ("", false, ""),
        ] {
            assert_eq!(key(path, windows), expected, "{path}");
        }
    }
}
