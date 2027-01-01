//! `gentle-screen`: agents launching desktop apps, looking at their windows
//! and using them, as `gentle-browser` does for pages. The shim runs
//! `gentle-shell-gpui --screen …`; this process does the work through the
//! OS (no running app needed) and prints a JSON answer. The ops and their
//! rules are `gentle_core::screen`; `cli` runs them; `native` is the OS:
//!
//! - `windows()`: on-screen app windows, frontmost first, in the units input
//!   uses (points on macOS, pixels on Windows and Linux), top-left origin;
//!   `window(id)`: one of them, looked up alone.
//! - `capture_window(&Window)` / `capture_screen()`: RGB pixels, any scale
//!   (`cli` scales a window's to its size, so its pixels are click points,
//!   and writes the JPEG).
//! - `parent(pid)`: a process's parent, for `may_drive`, from the OS (no
//!   process spawned); `alive(pid)`.
//! - `input_ready()`: Ok, or why input can't be sent (a permission).
//! - `focus(&Window, point)`: its app in front and, for input at a point,
//!   no other app's window over that point (`gentle_core::screen::in_front`),
//!   answering the window as it is then;
//!   then `click`, `type_text`, `key`, `scroll` with window-relative
//!   coordinates: the foreground path.
//! - `background(&Window, &Op)` (macOS only): the input op without bringing
//!   its app forward or moving the pointer, or `false` when it can't.
//! - `elements` (macOS; elsewhere what stands in for it here): a window's
//!   Accessibility elements, for `gentle_core::screen::elements`, and
//!   `owner(id)`, whose window it is even while it's off screen. `numbers`
//!   keeps the elements' numbers between commands.
//! - `waiting`: which launches still wait for their window.
//! - Windows only: `close(pid)`, what `quit` does there (Unix signals it).

pub mod cli;

/// A background browser action may be visible even when the app lacks focus.
#[cfg(target_os = "macos")]
pub(crate) fn visible_at(id: u64, x: f64, y: f64) -> bool {
    native::windows().is_ok_and(|windows| {
        windows
            .iter()
            .find(|w| (w.x..w.x + w.width).contains(&x) && (w.y..w.y + w.height).contains(&y))
            .is_some_and(|w| w.id == id)
    })
}
mod numbers;
mod waiting;

#[cfg(any(target_os = "macos", target_os = "linux"))]
const FOCUS_FAILED: &str = "couldn't bring the launched app to the front; no input was sent. Retry only when its window is in front";

/// The `screen` tool every agent loads (`gentle-screen.ts`), written into
/// the app's extensions folder with this executable's path in it.
pub fn install_extension() -> Option<std::path::PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let source = include_str!("gentle-screen.ts")
        .replace(
            "// __HOST_PATH__",
            include_str!("../../shared/host-path.ts"),
        )
        .replace(
            "__GENTLE_APP__",
            &serde_json::Value::from(exe.to_string_lossy()).to_string(),
        );
    let path = crate::shared::data_dir::app()?
        .join("extensions")
        .join("gentle-screen.ts");
    crate::features::genui::write_if_changed(&path, &source)?;
    Some(path)
}

#[cfg(target_os = "macos")]
#[path = "macos.rs"]
mod native;
#[cfg(target_os = "linux")]
#[path = "linux.rs"]
mod native;
#[cfg(windows)]
#[path = "windows.rs"]
mod native;

#[cfg(target_os = "macos")]
use native::{elements, owner};
/// Windows and Linux don't read elements yet: `cli` refuses what needs them
/// before it gets here, so there is never a place nor a kept number.
#[cfg(not(target_os = "macos"))]
mod elements {
    use gentle_core::screen::{Window, elements::Node};

    pub struct Reading {
        pub nodes: Vec<Node>,
        pub truncated: bool,
    }

    pub enum Place {}

    impl Reading {
        pub fn place(&self, _: usize) -> Option<Place> {
            None
        }
    }

    impl Place {
        pub fn point(&self) -> (f64, f64) {
            match *self {}
        }

        pub fn focus(&self) -> Result<(), String> {
            match *self {}
        }
    }

    pub fn read(_: &Window) -> Result<Reading, String> {
        Err(super::NO_ELEMENTS.into())
    }
}
#[cfg(not(target_os = "macos"))]
fn owner(_: u64) -> Result<Option<u32>, String> {
    Ok(None)
}

const NO_ELEMENTS: &str =
    "elements are only read on macOS for now; nothing was sent. Use screenshots and x, y here";

/// Whether process `pid` is still running on this machine.
pub(crate) fn process_alive(pid: u32) -> bool {
    native::alive(pid)
}
