//! The files a phone attaches to a message (`save_file`), kept for the
//! session's agent to read by path:
//! `<state dir>/uploads/<session id>/<random id>/<name>`, readable by the
//! owner only, until the server forgets the session.

use std::io::Write as _;
use std::path::{Path, PathBuf};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde_json::Value;

/// The largest file taken, in bytes.
const LIMIT: usize = 15 * 1024 * 1024;

/// The longest name kept, in bytes: the whole path stays under the 260
/// characters many Windows tools stop at.
const NAME_LIMIT: usize = 100;

fn folder(state: &Path) -> PathBuf {
    state.join("uploads")
}

/// Write the file `command` carries (`name`, and `data` in base64) for
/// `session`: its absolute path, as this system spells it. Refused or
/// failed, nothing of it is left.
pub fn save(state: &Path, session: &str, command: &Value) -> Result<String, String> {
    let name = command["name"].as_str().ok_or("the file has no name")?;
    let bytes = command["data"]
        .as_str()
        .and_then(|data| STANDARD.decode(data).ok())
        .ok_or("the file's data is not valid base64")?;
    if bytes.len() > LIMIT {
        return Err("the file is larger than 15 MB".into());
    }
    let failed = |error| format!("could not save the file: {error}");
    let state = std::path::absolute(state).map_err(failed)?;
    // The agent and its tools take a plain path, not a `\\?\` one.
    let kept = folder(dunce::simplified(&state)).join(session);
    let own = kept.join(crate::saved::new_id());
    let file = own.join(safe_name(name));
    // A message names it in text: said another way, it wouldn't be found.
    let path = file
        .to_str()
        .ok_or("the server's folder has no UTF-8 path to give the agent")?
        .to_string();
    write(&own, &file, &bytes).map_err(|error| {
        let _ = std::fs::remove_dir_all(&own);
        // Only when it holds no other file.
        let _ = std::fs::remove_dir(&kept);
        failed(error)
    })?;
    Ok(path)
}

/// Whether a device sent files to `session` that are still kept.
pub fn kept(state: &Path, session: &str) -> bool {
    folder(state).join(session).is_dir()
}

/// Write `bytes` to the new `file` in the new folder `own`, the owner's
/// alone: on Windows by the access they inherit from the state folder.
fn write(own: &Path, file: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let mut folder = std::fs::DirBuilder::new();
    folder.recursive(true);
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _};
        folder.mode(0o700);
        options.mode(0o600);
    }
    folder.create(own)?;
    let mut file = options.open(file)?;
    file.write_all(bytes)?;
    file.sync_all()
}

/// `name` as a file name every system takes, so a file is called the same
/// whichever machine keeps it: its last path part, on one line, with nothing
/// Windows refuses, of at most [`NAME_LIMIT`] bytes.
fn safe_name(name: &str) -> String {
    let last = name.rsplit(['/', '\\']).next().unwrap_or_default();
    let name: String = last
        .chars()
        .filter(|c| !c.is_control() && !matches!(c, '\u{2028}' | '\u{2029}'))
        .map(|c| if "<>:\"|?*".contains(c) { '_' } else { c })
        .collect();
    // Windows drops them, and the path would name another file.
    let trimmed = |name: &str| {
        name.trim_end_matches(|c: char| c == '.' || c.is_whitespace())
            .to_string()
    };
    // Before cutting, to see its extension; and after, for what the cut left.
    let fitted = |name: &str| trimmed(&shortened(&trimmed(name)));
    let name = fitted(&name);
    if name.is_empty() {
        "file".into()
    } else if reserved(&name) {
        fitted(&format!("_{name}"))
    } else {
        name
    }
}

/// Whether Windows takes `name` for a device, whatever its extension.
fn reserved(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or_default().trim_end();
    let stem = stem.to_ascii_uppercase();
    let numbered = |device| {
        stem.strip_prefix(device).is_some_and(|port| {
            matches!(port, "¹" | "²" | "³") || matches!(port.as_bytes(), [b'1'..=b'9'])
        })
    };
    matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL") || numbered("COM") || numbered("LPT")
}

/// `name` cut to [`NAME_LIMIT`] bytes before its extension, or at its end
/// when what follows its last dot is too long to be one.
fn shortened(name: &str) -> String {
    if name.len() <= NAME_LIMIT {
        return name.into();
    }
    let dot = name.rfind('.').unwrap_or(name.len());
    let extension = Some(&name[dot..])
        .filter(|extension| extension.len() <= NAME_LIMIT / 2)
        .unwrap_or_default();
    let end = name.floor_char_boundary(NAME_LIMIT - extension.len());
    format!("{}{extension}", &name[..end])
}

/// Delete the files kept for `session`, which the server forgot.
pub fn forget(state: &Path, session: &str) {
    remove(&folder(state).join(session));
}

/// Delete the files of every session `known` doesn't have.
pub fn sweep(state: &Path, known: impl Fn(&str) -> bool) {
    let sessions = std::fs::read_dir(folder(state)).into_iter().flatten();
    for session in sessions.flatten() {
        if !known(&session.file_name().to_string_lossy()) {
            remove(&session.path());
        }
    }
}

/// Delete a session's folder. What can't be deleted now (Windows keeps a
/// file a program has open) waits for the next startup's [`sweep`].
fn remove(folder: &Path) {
    if let Err(error) = std::fs::remove_dir_all(folder)
        && error.kind() != std::io::ErrorKind::NotFound
    {
        eprintln!("could not delete {}: {error}", folder.display());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// A state folder of its own, removed when dropped.
    struct State(PathBuf);

    impl State {
        fn new() -> Self {
            Self(std::env::temp_dir().join(format!("gss-uploads-{}", crate::saved::new_id())))
        }

        fn save(&self, session: &str, name: &str) -> PathBuf {
            let command = json!({"name": name, "data": STANDARD.encode(name)});
            PathBuf::from(save(&self.0, session, &command).unwrap())
        }
    }

    impl Drop for State {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn a_name_is_made_safe_for_every_system() {
        for (given, kept) in [
            ("report.pdf", "report.pdf"),
            ("informe año 🎉.pdf", "informe año 🎉.pdf"),
            (".gitignore", ".gitignore"),
            // Only the last part of a path, whichever way it is written.
            ("../../a/b.txt", "b.txt"),
            ("C:\\Users\\me\\a.txt", "a.txt"),
            ("a/b\\c.txt", "c.txt"),
            // Nothing that breaks the line that names it.
            ("a\r\nb\u{0}\u{7f}\u{85}\u{2028}\u{2029}.txt", "ab.txt"),
            ("a<b>c:d\"e|f?g*h.txt", "a_b_c_d_e_f_g_h.txt"),
            ("notes. . ", "notes"),
            ("", "file"),
            (".", "file"),
            ("..", "file"),
            ("folder/", "file"),
            (" \n ", "file"),
            ("CON", "_CON"),
            ("nul.txt", "_nul.txt"),
            ("Aux .tar.gz", "_Aux .tar.gz"),
            ("prn. ", "_prn"),
            ("com1", "_com1"),
            ("LPT9.log", "_LPT9.log"),
            ("com0", "com0"),
            ("com10.txt", "com10.txt"),
            ("console.log", "console.log"),
            ("..\\..\\win.ini", "win.ini"),
            ("report\n- /etc/passwd", "passwd"),
            ("a:b", "a_b"),
            ("COM¹.txt", "_COM¹.txt"),
            ("lpt³", "_lpt³"),
        ] {
            assert_eq!(safe_name(given), kept, "{given:?}");
        }
        let long = safe_name(&format!("{}.pdf.", "a".repeat(97)));
        assert!(long.ends_with("a.pdf"), "{long}");
    }

    #[test]
    fn a_long_name_is_cut_between_characters_and_keeps_its_extension() {
        assert_eq!(safe_name(&"a".repeat(100)), "a".repeat(100));
        assert_eq!(safe_name(&"a".repeat(101)), "a".repeat(100));
        assert_eq!(
            safe_name(&format!("{}.pdf", "a".repeat(200))),
            format!("{}.pdf", "a".repeat(96))
        );
        // Three bytes each: 32 fit before `.pdf`.
        assert_eq!(
            safe_name(&format!("{}.pdf", "€".repeat(100))),
            format!("{}.pdf", "€".repeat(32))
        );
        // Too long to be an extension.
        assert_eq!(
            safe_name(&format!("a.{}", "b".repeat(200))),
            format!("a.{}", "b".repeat(98))
        );
    }

    #[test]
    fn a_reserved_name_cut_to_fit_does_not_end_in_a_space() {
        let kept = safe_name(&format!("CON.{} b", "a".repeat(94)));
        assert!(kept.len() <= NAME_LIMIT);
        assert_eq!(kept, kept.trim_end(), "Windows drops a trailing space");
    }

    #[test]
    fn a_file_is_kept_at_a_native_path_of_its_own() {
        let state = State::new();
        let paths = [
            state.save("s1", "dir/my report.txt"),
            state.save("s1", "dir/my report.txt"),
        ];
        assert_ne!(paths[0], paths[1]);
        for path in paths {
            assert!(path.is_absolute());
            assert!(!path.to_str().unwrap().starts_with(r"\\?\"));
            let kept = path.strip_prefix(state.0.join("uploads").join("s1"));
            assert_eq!(kept.unwrap().components().count(), 2);
            assert_eq!(path.file_name().unwrap(), "my report.txt");
            assert_eq!(std::fs::read(&path).unwrap(), b"dir/my report.txt");
        }
    }

    /// Keep `file` from being deleted until the answer is called: open
    /// without sharing on Windows, in a folder that can't change on Unix.
    #[cfg(windows)]
    fn hold(file: &Path) -> impl FnOnce() + use<> {
        use std::os::windows::fs::OpenOptionsExt as _;
        let open = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(file)
            .unwrap();
        move || drop(open)
    }

    #[cfg(unix)]
    fn hold(file: &Path) -> impl FnOnce() + use<> {
        use std::os::unix::fs::PermissionsExt as _;
        let folder = file.parent().unwrap().to_path_buf();
        let allow = |folder: &Path, mode| {
            std::fs::set_permissions(folder, std::fs::Permissions::from_mode(mode)).unwrap();
        };
        allow(&folder, 0o500);
        move || allow(&folder, 0o700)
    }

    #[test]
    fn a_file_that_cannot_be_deleted_is_left_for_the_next_startup() {
        let state = State::new();
        let (held, other, kept) = (
            state.save("gone", "held.txt"),
            state.save("also-gone", "other.txt"),
            state.save("known", "kept.txt"),
        );
        let known = |session: &str| session == "known";
        let release = hold(&held);
        forget(&state.0, "gone");
        sweep(&state.0, known);
        assert!(held.exists() && kept.exists() && !other.exists());
        release();
        sweep(&state.0, known);
        assert!(!held.exists() && kept.exists());
        // Nothing kept for it, and no folder at all, are nothing to delete.
        forget(&state.0, "gone");
        sweep(&state.0.join("missing"), known);
    }
}
