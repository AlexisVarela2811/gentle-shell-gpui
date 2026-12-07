//! The display server the window uses on Linux: X11, through XWayland under
//! a Wayland session, so the in-app browser can embed WebKitGTK as a child
//! window (Wayland has none). `GENTLE_SHELL_GPUI_WAYLAND=1` keeps it on
//! Wayland, and so does WSLg unless that is `0`, since its XWayland windows
//! wear a frame the app can't remove
//! (`gentle_core::display_server::linux_window`). Only GPUI is told: the
//! process keeps `WAYLAND_DISPLAY`, so terminals and agents still run
//! Wayland programs natively.

use gentle_core::display_server::DisplayServer;

/// The display server the window connects to (Linux; elsewhere `None`).
pub fn window() -> DisplayServer {
    if !cfg!(target_os = "linux") {
        return DisplayServer::None;
    }
    gentle_core::display_server::linux_window(
        std::env::var_os("WAYLAND_DISPLAY").as_deref(),
        std::env::var_os("DISPLAY").as_deref(),
        std::env::var_os(gentle_core::display_server::NATIVE_WAYLAND_ENV).as_deref(),
        std::env::var_os("WSL_DISTRO_NAME").as_deref(),
    )
}

/// The windowing GPUI starts in when it isn't the one it would pick itself:
/// X11 under a Wayland session. Programs GPUI launches for the app (a URL's
/// browser, `xdg-open`) get this environment, so they too start on XWayland
/// unless they are already running.
#[cfg(target_os = "linux")]
pub fn windowing() -> Option<gpui_kit::WindowingRequest> {
    ensure_x11_authority();
    let detected = gpui_kit::GraphicalEnvironment::detect();
    let on_wayland = detected
        .wayland_display
        .as_ref()
        .is_some_and(|display| !display.is_empty());
    (on_wayland && window() == DisplayServer::X11).then_some(gpui_kit::WindowingRequest::Windowed(
        gpui_kit::GraphicalEnvironment {
            wayland_display: None,
            ..detected
        },
    ))
}

/// XWayland keeps its per-session X cookie in `$XDG_RUNTIME_DIR/xauth_*`, and a
/// Wayland session need not export `XAUTHORITY`. The window connects to X11 (so
/// the in-app browser can embed), and without the cookie that connection fails
/// with "Authorization required, but no authorization protocol specified".
/// When `XAUTHORITY` is unset, point it at the runtime dir's cookie (newest),
/// else `~/.Xauthority`, before GPUI connects.
#[cfg(target_os = "linux")]
fn ensure_x11_authority() {
    use std::path::PathBuf;
    if window() != DisplayServer::X11 {
        return;
    }
    if std::env::var_os("XAUTHORITY").is_some_and(|value| !value.is_empty()) {
        return;
    }
    let runtime_cookies = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .map(|dir| runtime_xauth_cookies(&dir))
        .unwrap_or_default();
    let home_xauthority = std::env::var_os("HOME")
        .map(|home| PathBuf::from(home).join(".Xauthority"))
        .filter(|path| path.is_file());
    if let Some(path) =
        gentle_core::display_server::x11_authority_cookie(&runtime_cookies, home_xauthority)
    {
        // SAFETY: the app has not started its threads yet (this runs before
        // `App::run`), so no other thread reads or writes the environment.
        unsafe {
            std::env::set_var("XAUTHORITY", path);
        }
    }
}

/// The `xauth_*` cookies in a runtime dir, each with its modification time.
#[cfg(target_os = "linux")]
fn runtime_xauth_cookies(
    dir: &std::path::Path,
) -> Vec<(std::path::PathBuf, std::time::SystemTime)> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name();
            if !name.to_string_lossy().starts_with("xauth_") {
                return None;
            }
            let modified = entry.metadata().ok()?.modified().ok()?;
            Some((entry.path(), modified))
        })
        .collect()
}
