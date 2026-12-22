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

/// An XWayland cookie file the caller found in `$XDG_RUNTIME_DIR`
/// ([`is_runtime_x11_cookie`]), with its modification time and its bytes.
pub struct RuntimeCookie {
    pub path: PathBuf,
    pub modified: SystemTime,
    pub contents: Vec<u8>,
}

/// The X authority file to connect with when `XAUTHORITY` is unset: the newest
/// XWayland cookie in `$XDG_RUNTIME_DIR` that has a record for `x11_display`
/// ([`xauthority_covers_display`]), else `~/.Xauthority` when the caller found
/// one. A Wayland session need not export `XAUTHORITY`, so GPUI's X11
/// connection otherwise fails with "Authorization required, but no
/// authorization protocol specified". Matching the display keeps a cookie
/// left by an earlier compositor, or by another of the user's sessions, from
/// being picked for a server it can't open. The caller reads the runtime dir
/// and checks the home file; this only chooses.
///
/// Only under a Wayland session (`wayland_display` set and not empty), the
/// XWayland case: the runtime dir belongs to the user, not the session, so in
/// a plain X11 session (`ssh -X`, a local X server) it may hold another
/// session's cookie, and libxcb already falls back to `~/.Xauthority`.
pub fn x11_authority_cookie(
    wayland_display: Option<&OsStr>,
    x11_display: Option<&OsStr>,
    runtime_cookies: &[RuntimeCookie],
    home_xauthority: Option<PathBuf>,
) -> Option<PathBuf> {
    if wayland_display.is_none_or(OsStr::is_empty) {
        return None;
    }
    let number = x11_display
        .and_then(OsStr::to_str)
        .and_then(x11_display_number);
    number
        .and_then(|number| {
            runtime_cookies
                .iter()
                .filter(|cookie| xauthority_covers_display(&cookie.contents, &number))
                .max_by_key(|cookie| cookie.modified)
        })
        .map(|cookie| cookie.path.clone())
        .or(home_xauthority)
}

/// The display number of a local X display name (`:N[.screen]`,
/// `unix:N[.screen]` or `unix/:N[.screen]`), as an Xauthority record writes it: `":1.0"` and
/// `":01"` → `"1"` (the X client reads the number as an integer). `None` for a
/// display on another host or over TCP: XWayland's cookies are local records,
/// which the client rejects for such a connection, so the home file stays.
fn x11_display_number(display: &str) -> Option<String> {
    let (prefix, after) = display.rsplit_once(':')?;
    let host = prefix.strip_prefix("unix/").unwrap_or(prefix);
    if !matches!(host, "" | "unix") {
        return None;
    }
    let number = after.split_once('.').map_or(after, |(number, _)| number);
    if number.is_empty() || !number.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    number.parse::<u16>().ok().map(|number| number.to_string())
}

/// Whether an Xauthority file holds a record for display `number`. Each record
/// is a big-endian `u16` family and four fields (address, number, name, data),
/// each a big-endian `u16` length and its bytes. A record with an empty number
/// fits every display, as in libXau (mutter writes its cookie that way). A
/// truncated tail is ignored.
pub fn xauthority_covers_display(contents: &[u8], number: &str) -> bool {
    fn field<'a>(rest: &mut &'a [u8]) -> Option<&'a [u8]> {
        let (len, tail) = rest.split_first_chunk::<2>()?;
        let len = usize::from(u16::from_be_bytes(*len));
        let (value, tail) = (tail.get(..len)?, &tail[len..]);
        *rest = tail;
        Some(value)
    }
    let mut rest = contents;
    while let Some((_family, tail)) = rest.split_first_chunk::<2>() {
        rest = tail;
        // Address, number, name, data, in that order.
        let (Some(_), Some(record_number), Some(_), Some(_)) = (
            field(&mut rest),
            field(&mut rest),
            field(&mut rest),
            field(&mut rest),
        ) else {
            return false;
        };
        if record_number.is_empty() || record_number == number.as_bytes() {
            return true;
        }
    }
    false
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

    /// An Xauthority file with one MIT-MAGIC-COOKIE-1 record per display
    /// number (empty: any display).
    fn xauthority(numbers: &[&str]) -> Vec<u8> {
        let mut file = Vec::new();
        for number in numbers {
            file.extend_from_slice(&256u16.to_be_bytes()); // FamilyLocal
            for field in [
                &b"host"[..],
                number.as_bytes(),
                b"MIT-MAGIC-COOKIE-1",
                &[7; 16],
            ] {
                file.extend_from_slice(&(field.len() as u16).to_be_bytes());
                file.extend_from_slice(field);
            }
        }
        file
    }

    fn cookie(name: &str, secs: u64, numbers: &[&str]) -> RuntimeCookie {
        RuntimeCookie {
            path: PathBuf::from("/run/user/1000").join(name),
            modified: SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(secs),
            contents: xauthority(numbers),
        }
    }

    #[test]
    fn an_xauthority_file_covers_the_displays_it_has_a_record_for() {
        let file = xauthority(&["0", "12"]);
        assert!(xauthority_covers_display(&file, "0"));
        assert!(xauthority_covers_display(&file, "12"));
        assert!(!xauthority_covers_display(&file, "1"));
        // Mutter's records carry no number: any display.
        assert!(xauthority_covers_display(&xauthority(&[""]), "3"));
        assert!(!xauthority_covers_display(&[], "0"));
        // A record cut short is not read as one.
        let mut cut = xauthority(&["1"]);
        cut.truncate(cut.len() - 1);
        assert!(!xauthority_covers_display(&cut, "1"));
    }

    #[test]
    fn the_x11_cookie_is_the_newest_runtime_cookie_for_the_display_else_the_home_file() {
        let (wayland, x11) = (os("wayland-0"), os(":1"));
        let old = cookie("xauth_old", 0, &["1"]);
        let new = cookie("xauth_new", 10, &["1"]);
        // The newest runtime cookie wins, whatever the order.
        for cookies in [
            [
                cookie("xauth_old", 0, &["1"]),
                cookie("xauth_new", 10, &["1"]),
            ],
            [
                cookie("xauth_new", 10, &["1"]),
                cookie("xauth_old", 0, &["1"]),
            ],
        ] {
            assert_eq!(
                x11_authority_cookie(wayland, x11, &cookies, None),
                Some(new.path.clone())
            );
        }
        // A newer cookie for another display (a compositor restarted on
        // another number, another session) is passed over.
        let other = cookie("xauth_other", 20, &["0"]);
        let cookies = [old, other];
        assert_eq!(
            x11_authority_cookie(wayland, x11, &cookies, None),
            Some(cookies[0].path.clone())
        );
        // The screen in `DISPLAY` and mutter's numberless records still match.
        let mutter = [cookie(".mutter-Xwaylandauth.AB12", 0, &[""])];
        assert_eq!(
            x11_authority_cookie(wayland, os(":1.0"), &mutter, None),
            Some(mutter[0].path.clone())
        );
        // No runtime cookie for the display: the home file the caller found,
        // else nothing.
        let home = PathBuf::from("/home/me/.Xauthority");
        let stale = [cookie("xauth_stale", 30, &["5"])];
        assert_eq!(
            x11_authority_cookie(wayland, x11, &stale, Some(home.clone())),
            Some(home.clone())
        );
        assert_eq!(x11_authority_cookie(wayland, x11, &[], None), None);
        // A zero-padded number is the same display; `unix:` is still local.
        for display in [":01", "unix:1", "unix/:1", ":001.0"] {
            assert_eq!(
                x11_authority_cookie(wayland, os(display), std::slice::from_ref(&new), None),
                Some(new.path.clone()),
                "{display}"
            );
        }
        // A remote or TCP display never takes a local runtime cookie: the
        // client would reject it, so the home file the caller found stays.
        for display in ["remote.example:1", "tcp/remote.example:1", "localhost:1"] {
            assert_eq!(
                x11_authority_cookie(
                    wayland,
                    os(display),
                    std::slice::from_ref(&new),
                    Some(home.clone())
                ),
                Some(home.clone()),
                "{display}"
            );
        }
        // A runtime cookie for the display beats the home file.
        assert_eq!(
            x11_authority_cookie(wayland, x11, std::slice::from_ref(&new), Some(home)),
            Some(new.path.clone())
        );
    }

    #[test]
    fn without_a_wayland_session_no_x11_cookie_is_chosen() {
        // A plain X11 session (`ssh -X`, a local X server) while the same user
        // has a Wayland session elsewhere: the runtime dir holds that other
        // session's cookie, and libxcb already falls back to `~/.Xauthority`.
        let other_session = [cookie("xauth_other", 0, &["10"])];
        let home = PathBuf::from("/home/me/.Xauthority");
        for wayland in [None, os("")] {
            assert_eq!(
                x11_authority_cookie(
                    wayland,
                    os("localhost:10.0"),
                    &other_session,
                    Some(home.clone())
                ),
                None,
                "{wayland:?}"
            );
        }
    }
}
