//! The numbers `elements` gave a window's elements, kept between commands
//! (each is a new process): `<data dir>/screen/elements-<window>.json`, for
//! its owner alone to read. It has the elements' labels, never their values.

use std::path::{Path, PathBuf};

use gentle_core::screen::Window;
use gentle_core::screen::elements::Numbering;

/// `<data dir>/screen`.
pub fn dir() -> Option<PathBuf> {
    Some(crate::shared::data_dir::app()?.join("screen"))
}

fn file(dir: &Path, window: u64) -> PathBuf {
    dir.join(format!("elements-{window}.json"))
}

/// The numbers of window `w`'s last answer, if it had one.
pub fn load(dir: &Path, w: &Window) -> Option<Numbering> {
    read(&file(dir, w.id)).filter(|kept| kept.pid == w.pid)
}

fn read(path: &Path) -> Option<Numbering> {
    serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()
}

/// Written to a sibling and renamed over, so a number is never lost half way.
pub fn save(dir: &Path, w: &Window, numbering: &Numbering) -> std::io::Result<()> {
    use std::io::Write as _;
    std::fs::create_dir_all(dir)?;
    let path = file(dir, w.id);
    let tmp = path.with_extension("tmp");
    // One a crash left could be readable by others.
    let _ = std::fs::remove_file(&tmp);
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let text = serde_json::to_string(numbering).map_err(std::io::Error::other)?;
    options
        .open(&tmp)
        .and_then(|mut file| file.write_all(text.as_bytes()))
        .and_then(|()| std::fs::rename(&tmp, &path))
}

/// Drop the numbers of the windows `gone` says are (window id, process).
pub fn forget(dir: &Path, gone: impl Fn(u64, u32) -> bool) {
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = entry.file_name();
        let window = name
            .to_str()
            .and_then(|n| n.strip_prefix("elements-")?.strip_suffix(".json"))
            .and_then(|id| id.parse().ok());
        if let Some(window) = window
            && read(&entry.path()).is_none_or(|kept| gone(window, kept.pid))
        {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn window(id: u64, pid: u32) -> Window {
        Window {
            id,
            pid,
            app: String::new(),
            title: String::new(),
            x: 0.,
            y: 0.,
            width: 1.,
            height: 1.,
        }
    }

    #[test]
    fn numbers_are_kept_per_window_for_their_owner_until_it_goes() {
        let dir = std::env::temp_dir().join(format!("gs-numbers-{}", std::process::id()));
        let (one, two) = (window(1, 10), window(2, 20));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("launched.json"), "[10]").unwrap();
        save(&dir, &one, &Numbering::new(10)).unwrap();
        save(&dir, &one, &Numbering::new(10)).unwrap();
        save(&dir, &two, &Numbering::new(20)).unwrap();
        assert_eq!(load(&dir, &one), Some(Numbering::new(10)));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(file(&dir, 1)).unwrap().permissions();
            assert_eq!(mode.mode() & 0o777, 0o600);
        }
        // Another process's window with the same id.
        assert_eq!(load(&dir, &window(1, 11)), None);
        forget(&dir, |id, pid| (id, pid) == (1, 10));
        assert_eq!(load(&dir, &one), None);
        assert_eq!(load(&dir, &two), Some(Numbering::new(20)));
        assert!(dir.join("launched.json").exists());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
