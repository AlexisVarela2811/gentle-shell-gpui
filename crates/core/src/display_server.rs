//! Which display server the app's window uses on Linux. Only X11 has child
//! windows, which the in-app browser (WebKitGTK) needs, so under a Wayland
//! session the window runs on XWayland whenever one is reachable, unless the
//! user asks for native Wayland with [`NATIVE_WAYLAND_ENV`]. Under WSLg the
//! default flips: its X11 window manager frames every XWayland window with a
//! light title bar no theme reaches (it lacks `_GTK_FRAME_EXTENTS`, so the
//! window can't draw its own), while its Wayland windows get none.

use std::ffi::OsStr;
use std::path::PathBuf;
use std::time::SystemTime;

/// Any value but empty or `0` keeps the window on Wayland under a Wayland
/// session, at the cost of the in-app browser; `0` keeps it on XWayland,
/// WSLg's frame included.
pub const NATIVE_WAYLAND_ENV: &str = "GENTLE_SHELL_GPUI_WAYLAND";

/// The display server a Linux window connects to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DisplayServer {
    Wayland,
    X11,
    /// Neither variable names one: GPUI starts headless.
    None,
}

/// The window's display server from the session's `WAYLAND_DISPLAY` and
/// `DISPLAY`, the user's [`NATIVE_WAYLAND_ENV`] and `WSL_DISTRO_NAME`
/// (set inside WSL, whose WSLg names both servers). GPUI alone prefers
/// Wayland; the app prefers X11 (XWayland under a Wayland session) so the
/// in-app browser can embed, except under WSLg, and stays on Wayland when
/// asked to or when no X server is named. Empty variables name nothing, as
/// in GPUI.
pub fn linux_window(
    wayland_display: Option<&OsStr>,
    x11_display: Option<&OsStr>,
    native_wayland: Option<&OsStr>,
    wsl_distro: Option<&OsStr>,
) -> DisplayServer {
    let set = |value: Option<&OsStr>| value.is_some_and(|value| !value.is_empty());
    let native = match native_wayland.filter(|value| !value.is_empty()) {
        Some(value) => value != "0",
        None => set(wsl_distro),
    };
    match (set(wayland_display), set(x11_display)) {
        (true, true) if native => DisplayServer::Wayland,
        (_, true) => DisplayServer::X11,
        (true, false) => DisplayServer::Wayland,
        (false, false) => DisplayServer::None,
    }
}

/// Whether a file of `$XDG_RUNTIME_DIR` named `name` is the X cookie a
/// compositor wrote for its XWayland: `xauth_*` (KWin and others) or
/// `.mutter-Xwaylandauth.*` (GNOME's mutter).
pub fn is_runtime_x11_cookie(name: &str) -> bool {
    name.starts_with("xauth_") || name.starts_with(".mutter-Xwaylandauth.")
}

/// The X authority file to connect with when `XAUTHORITY` is unset: the newest
/// XWayland cookie in `$XDG_RUNTIME_DIR` ([`is_runtime_x11_cookie`]; one is
/// written per session), else `~/.Xauthority` when the caller found one. A Wayland session need not
/// export `XAUTHORITY`, so GPUI's X11 connection otherwise fails with
/// "Authorization required, but no authorization protocol specified". The
/// caller reads the runtime dir and checks the home file; this only chooses.
///
/// Only under a Wayland session (`wayland_display` set and not empty), the
/// XWayland case: the runtime dir belongs to the user, not the session, so in
/// a plain X11 session (`ssh -X`, a local X server) it may hold another
/// session's cookie, and libxcb already falls back to `~/.Xauthority`.
pub fn x11_authority_cookie(
    wayland_display: Option<&OsStr>,
    runtime_cookies: &[(PathBuf, SystemTime)],
    home_xauthority: Option<PathBuf>,
) -> Option<PathBuf> {
    if wayland_display.is_none_or(OsStr::is_empty) {
        return None;
    }
    runtime_cookies
        .iter()
        .max_by_key(|(_, modified)| *modified)
        .map(|(path, _)| path.clone())
        .or(home_xauthority)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn os(value: &str) -> Option<&OsStr> {
        Some(OsStr::new(value))
    }

    #[test]
    fn a_wayland_session_with_xwayland_runs_the_window_on_x11_unless_the_user_opts_out() {
        let (wayland, x11) = (os("wayland-0"), os(":0"));
        assert_eq!(linux_window(wayland, x11, None, None), DisplayServer::X11);
        assert_eq!(
            linux_window(wayland, x11, os("0"), None),
            DisplayServer::X11
        );
        assert_eq!(linux_window(wayland, x11, os(""), None), DisplayServer::X11);
        assert_eq!(
            linux_window(wayland, x11, os("1"), None),
            DisplayServer::Wayland
        );
    }

    #[test]
    fn under_wslg_the_window_stays_on_wayland_unless_the_user_asks_for_x11() {
        let (wayland, x11, wsl) = (os("wayland-0"), os(":0"), os("Ubuntu"));
        assert_eq!(
            linux_window(wayland, x11, None, wsl),
            DisplayServer::Wayland
        );
        assert_eq!(
            linux_window(wayland, x11, os(""), wsl),
            DisplayServer::Wayland
        );
        assert_eq!(linux_window(wayland, x11, os("0"), wsl), DisplayServer::X11);
        // An empty distro name is no WSL; X11 alone is still X11.
        assert_eq!(linux_window(wayland, x11, None, os("")), DisplayServer::X11);
        assert_eq!(linux_window(None, x11, None, wsl), DisplayServer::X11);
    }

    #[test]
    fn only_the_display_servers_the_session_names_are_used() {
        // Wayland without XWayland stays on Wayland; X11 alone is X11, even
        // when the user asked for Wayland.
        assert_eq!(
            linux_window(os("wayland-0"), None, None, None),
            DisplayServer::Wayland
        );
        assert_eq!(
            linux_window(os("wayland-0"), os(""), None, None),
            DisplayServer::Wayland
        );
        assert_eq!(
            linux_window(None, os(":0"), os("1"), None),
            DisplayServer::X11
        );
        assert_eq!(
            linux_window(os(""), os(":0"), os("1"), None),
            DisplayServer::X11
        );
        assert_eq!(linux_window(os(""), None, None, None), DisplayServer::None);
    }

    #[test]
    fn a_runtime_x11_cookie_is_the_one_kwin_or_mutter_writes() {
        assert!(is_runtime_x11_cookie("xauth_AbC123"));
        assert!(is_runtime_x11_cookie(".mutter-Xwaylandauth.9XK2A3"));
        // Anything else in the runtime dir is not a cookie.
        for other in [
            "xauth",
            "Xauthority",
            ".Xauthority",
            "mutter-Xwaylandauth.9XK2A3",
            ".mutter-Xwaylandauth",
            "wayland-0",
            "",
        ] {
            assert!(!is_runtime_x11_cookie(other), "{other}");
        }
    }

    #[test]
    fn the_x11_cookie_is_the_newest_runtime_xauth_else_the_home_file() {
        use std::path::PathBuf;
        use std::time::{Duration, SystemTime};
        let epoch = SystemTime::UNIX_EPOCH;
        let old = (PathBuf::from("/run/user/1000/xauth_old"), epoch);
        let new = (
            PathBuf::from("/run/user/1000/xauth_new"),
            epoch + Duration::from_secs(10),
        );
        let wayland = os("wayland-0");
        // The newest runtime cookie wins, whatever the order.
        assert_eq!(
            x11_authority_cookie(wayland, &[old.clone(), new.clone()], None),
            Some(new.0.clone())
        );
        assert_eq!(
            x11_authority_cookie(wayland, &[new.clone(), old.clone()], None),
            Some(new.0.clone())
        );
        // No runtime cookie: the home file the caller found, else nothing.
        let home = PathBuf::from("/home/me/.Xauthority");
        assert_eq!(
            x11_authority_cookie(wayland, &[], Some(home.clone())),
            Some(home.clone())
        );
        assert_eq!(x11_authority_cookie(wayland, &[], None), None);
        // A runtime cookie beats the home file.
        assert_eq!(
            x11_authority_cookie(wayland, std::slice::from_ref(&new), Some(home.clone())),
            Some(new.0)
        );
    }

    #[test]
    fn without_a_wayland_session_no_x11_cookie_is_chosen() {
        use std::path::PathBuf;
        use std::time::SystemTime;
        // A plain X11 session (`ssh -X`, a local X server) while the same user
        // has a Wayland session elsewhere: the runtime dir holds that other
        // session's cookie, and libxcb already falls back to `~/.Xauthority`.
        let other_session = (
            PathBuf::from("/run/user/1000/xauth_other"),
            SystemTime::UNIX_EPOCH,
        );
        let home = PathBuf::from("/home/me/.Xauthority");
        for wayland in [None, os("")] {
            assert_eq!(
                x11_authority_cookie(
                    wayland,
                    std::slice::from_ref(&other_session),
                    Some(home.clone())
                ),
                None,
                "{wayland:?}"
            );
        }
    }
}
