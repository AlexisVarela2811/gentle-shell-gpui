//! The in-app browser on Linux: WebKitGTK as a child of the app's X11 window.
//! GPUI hands out an XCB handle and `wry` takes an Xlib one; both name the
//! same X window. GTK must be initialized once and its loop pumped while a
//! web view exists (one task shared by every view calls `pump`). Under a
//! Wayland session the window runs on XWayland (`platform::display`), and GTK
//! is kept on X11 too; Wayland has no child windows, so a window left on
//! Wayland keeps the canvas in the browser Gentle Shell opened.

use std::cell::{Cell, OnceCell, RefCell};
use std::ffi::c_ulong;

use gentle_core::browser::Profile;
use std::sync::LazyLock;

use x11rb::protocol::xproto::{ConnectionExt as _, Window as XWindow};
use x11rb::rust_connection::RustConnection;

use gpui_kit::{Bounds, Pixels, Window};
use raw_window_handle::{
    HandleError, HasWindowHandle, RawWindowHandle, WindowHandle, XlibWindowHandle,
};

/// GTK's loop runs only when someone pumps it.
pub(super) const NEEDS_PUMP: bool = true;

/// Run GTK's pending events (WebKitGTK's drawing and input). Only called on
/// the main thread while a web view exists.
pub(super) fn pump() {
    if GTK.is_ok() {
        while gtk::events_pending() {
            gtk::main_iteration_do(false);
        }
    }
}

thread_local! {
    /// The app windows web views were built in, by X id (see [`page_focused`]).
    static HOSTS: RefCell<Vec<XWindow>> = const { RefCell::new(Vec::new()) };
    /// A connection of its own to ask X where the keyboard is, opened on first
    /// use (nothing if X can't be reached).
    static X: OnceCell<Option<RustConnection>> = const { OnceCell::new() };
    /// The window that last had the keyboard and whether it was the app's: the
    /// keyboard rarely moves between pump ticks.
    static LAST_FOCUS: Cell<Option<(XWindow, bool)>> = const { Cell::new(None) };
}

/// How deep under an app window the keyboard is looked for: a web view's own
/// X window is a child of the app's, and WebKit's sit under it.
const FOCUS_DEPTH: usize = 8;

/// The keyboard is inside one of the app's windows, a page included. GPUI
/// counts its window as inactive once the keyboard leaves it, and a page
/// takes it into its own X window (a child of the app's), so this asks X:
/// the focus window, or one of its ancestors, is a window a web view was
/// built in. Only called on the main thread, while no GPUI window is active.
pub(super) fn page_focused() -> bool {
    X.with(|x| {
        let Some(conn) = x.get_or_init(|| x11rb::connect(None).ok().map(|(conn, _)| conn)) else {
            return false;
        };
        let Some(focus) = conn
            .get_input_focus()
            .ok()
            .and_then(|cookie| cookie.reply().ok())
            .map(|reply| reply.focus)
        else {
            return false;
        };
        if let Some((last, inside)) = LAST_FOCUS.get()
            && last == focus
        {
            return inside;
        }
        let inside = HOSTS.with_borrow(|hosts| inside_hosts(conn, hosts, focus));
        LAST_FOCUS.set(Some((focus, inside)));
        inside
    })
}

/// `window` is one of `hosts` or under one, at most [`FOCUS_DEPTH`] deep.
/// `None` (0) and `PointerRoot` (1) are no window.
fn inside_hosts(conn: &RustConnection, hosts: &[XWindow], mut window: XWindow) -> bool {
    if window <= 1 {
        return false;
    }
    for _ in 0..FOCUS_DEPTH {
        if hosts.contains(&window) {
            return true;
        }
        match conn
            .query_tree(window)
            .ok()
            .and_then(|cookie| cookie.reply().ok())
        {
            Some(tree) if tree.parent != x11rb::NONE => window = tree.parent,
            _ => return false,
        }
    }
    false
}

/// Note `window` as one web views are built in, for [`page_focused`].
fn remember_host(window: XWindow) {
    HOSTS.with_borrow_mut(|hosts| {
        if !hosts.contains(&window) {
            hosts.push(window);
            LAST_FOCUS.set(None);
        }
    });
}

/// GTK, initialized on first use (always from the main thread). Only on X11,
/// the app window's display server, even under a Wayland session.
static GTK: LazyLock<Result<(), String>> = LazyLock::new(|| {
    gtk::gdk::set_allowed_backends("x11");
    gtk::init().map_err(|error| format!("The browser could not start GTK: {error}"))
});

/// The app's X window, as the Xlib handle `wry` asks for.
pub(super) struct Host(c_ulong);

impl HasWindowHandle for Host {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        let raw = RawWindowHandle::Xlib(XlibWindowHandle::new(self.0));
        // SAFETY: the app's window outlives the web view.
        Ok(unsafe { WindowHandle::borrow_raw(raw) })
    }
}

pub(super) fn host(window: &Window) -> Result<Host, String> {
    // GPUI's own `Window::window_handle` shadows the trait's.
    let id = match HasWindowHandle::window_handle(window).map(|handle| handle.as_raw()) {
        Ok(RawWindowHandle::Xcb(handle)) => handle.window.get() as c_ulong,
        Ok(RawWindowHandle::Xlib(handle)) => handle.window,
        _ => {
            return Err(format!(
                "The in-app browser needs X11, and this window is on Wayland \
             ({0} is set, it runs under WSLg, or the session has no \
             XWayland; {0}=0 keeps it on XWayland); the canvas opens in your \
             browser.",
                gentle_core::display_server::NATIVE_WAYLAND_ENV
            ));
        }
    };
    // X ids are 29 bits, whatever the handle's integer.
    remember_host(id as XWindow);
    Ok(Host(id))
}

struct FlushDisplay(gtk::gdk::Display);

impl Drop for FlushDisplay {
    fn drop(&mut self) {
        self.0.flush();
    }
}

pub(super) struct NativeView {
    webview: wry::WebView,
    // Wry queues destruction on GTK's display; flush after the view drops.
    _flush_display: FlushDisplay,
    /// The profile's WebKit context (its data folder); kept while the view lives.
    _context: Option<wry::WebContext>,
    /// Where it was last placed, and whether it showed.
    placed: Option<(Bounds<Pixels>, u32, bool)>,
}

impl NativeView {
    pub(super) fn new(
        host: Host,
        url: &str,
        background: (u8, u8, u8, u8),
        script: Option<&str>,
        sandbox: Option<&super::Sandbox>,
        profile: &Profile,
        relays: super::Relays,
    ) -> Result<Self, String> {
        GTK.clone()?;
        let display = gtk::gdk::Display::default()
            .ok_or_else(|| "The browser could not find a GTK display.".to_string())?;
        // Each profile is a WebKit context with a data folder of its own;
        // Private keeps nothing; Shared is the default every page used before.
        let mut context = (!profile.is_shared() && !profile.is_private())
            .then(|| super::profile_dir(profile).map(|dir| wry::WebContext::new(Some(dir))))
            .flatten();
        let builder = match context.as_mut() {
            Some(context) => wry::WebViewBuilder::new_with_web_context(context),
            None => wry::WebViewBuilder::new(),
        }
        .with_incognito(profile.is_private())
        .with_url(url)
        // Runs before the page's own scripts (a device panel names its device).
        .with_initialization_script(script.unwrap_or_default())
        .with_background_color(background)
        .with_bounds(start_rect())
        .with_visible(false);
        let builder = super::relay(builder, relays);
        let webview = match sandbox {
            Some(sandbox) => super::isolate(builder, sandbox),
            None => builder,
        }
        .build_as_child(&host)
        .map_err(|error| {
            format!("The browser could not start: {error}. It needs WebKitGTK 4.1.")
        })?;
        Ok(Self {
            webview,
            _flush_display: FlushDisplay(display),
            _context: context,
            placed: None,
        })
    }

    pub(super) fn place(&mut self, window: &Window, bounds: Bounds<Pixels>, visible: bool) {
        let scale = window.scale_factor();
        if self.placed == Some((bounds, scale.to_bits(), visible)) {
            return;
        }
        // Showing the GTK root can trigger a fresh allocation; size it afterwards.
        let _ = self.webview.set_visible(visible);
        let _ = self.webview.set_bounds(x11_rect(bounds, scale));
        self.placed = Some((bounds, scale.to_bits(), visible));
    }

    pub(super) fn load_url(&self, url: &str) {
        let _ = self.webview.load_url(url);
    }

    pub(super) fn reload(&self) {
        let _ = self.webview.reload();
    }

    pub(super) fn evaluate(&self, script: &str) {
        let _ = self.webview.evaluate_script(script);
    }

    /// The page lives in its own native window here, which takes the
    /// keyboard from the app's window, so GPUI never asks while it has it.
    pub(super) fn has_keyboard(&self) -> bool {
        false
    }

    /// Run `script`; `done` gets its value as JSON (nothing if it never ran).
    pub(super) fn evaluate_with(&self, script: &str, done: impl Fn(String) + Send + 'static) {
        let _ = self.webview.evaluate_script_with_callback(script, done);
    }

    /// The page as WebKitGTK draws it, as PNG bytes.
    pub(super) fn screenshot(&self, done: super::Shot) {
        use webkit2gtk::{SnapshotOptions, SnapshotRegion, WebViewExt as _};
        use wry::WebViewExtUnix as _;
        self.webview.webview().snapshot(
            SnapshotRegion::Visible,
            SnapshotOptions::NONE,
            None::<&gtk::gio::Cancellable>,
            move |result| {
                done(
                    result
                        .map_err(|error| format!("WebKitGTK couldn't take the picture: {error}"))
                        .and_then(surface_png),
                )
            },
        );
    }

    /// Forget the profile's cookies, storage and caches.
    pub(super) fn clear_data(&self) {
        let _ = self.webview.clear_all_browsing_data();
    }

    /// Hide the view now; the next `place` shows it again.
    pub(super) fn conceal(&mut self) {
        let _ = self.webview.set_visible(false);
        self.placed = None;
    }
}

/// Where a view starts, until the first `place`. It must be in physical
/// pixels: wry turns a start in logical pixels (its default) into physical
/// ones with a scale it derives from the X screen's size in millimeters,
/// which is infinite when the screen reports none (seen with several
/// monitors and an xrandr-scaled panel), and `dpi` panics on it (#1341).
fn start_rect() -> wry::Rect {
    wry::Rect {
        position: wry::dpi::PhysicalPosition::new(0, 0).into(),
        size: wry::dpi::PhysicalSize::new(1u32, 1u32).into(),
    }
}

fn x11_rect(bounds: Bounds<Pixels>, scale: f32) -> wry::Rect {
    let x = bounds.origin.x.as_f32();
    let y = bounds.origin.y.as_f32();
    let left = (x * scale).round() as i32;
    let top = (y * scale).round() as i32;
    let right = ((x + bounds.size.width.as_f32()) * scale).round() as i32;
    let bottom = ((y + bounds.size.height.as_f32()) * scale).round() as i32;
    wry::Rect {
        position: wry::dpi::PhysicalPosition::new(left, top).into(),
        size: wry::dpi::PhysicalSize::new(
            (right - left).max(0) as u32,
            (bottom - top).max(0) as u32,
        )
        .into(),
    }
}

/// The page lives in its own native window here, which gives the keyboard
/// back when the app's window is clicked.
pub(super) fn reclaim_keyboard(_window: &mut Window, _cx: &mut gpui_kit::App) {}

/// A cairo surface (premultiplied BGRA) as PNG bytes.
fn surface_png(surface: gtk::cairo::Surface) -> Result<Vec<u8>, String> {
    let image = gtk::cairo::ImageSurface::try_from(surface)
        .map_err(|_| "WebKitGTK's picture isn't an image".to_string())?;
    let (width, height, stride) = (
        image.width().max(0) as u32,
        image.height().max(0) as u32,
        image.stride().max(0) as usize,
    );
    let mut rgba = Vec::with_capacity(width as usize * height as usize * 4);
    image
        .with_data(|data| {
            for row in data.chunks(stride).take(height as usize) {
                for &[b, g, r, a] in row[..width as usize * 4].as_chunks::<4>().0 {
                    let unmul = |c: u8| {
                        if a == 0 {
                            0
                        } else {
                            (u16::from(c) * 255 / u16::from(a)).min(255) as u8
                        }
                    };
                    rgba.extend_from_slice(&[unmul(r), unmul(g), unmul(b), a]);
                }
            }
        })
        .map_err(|error| error.to_string())?;
    super::png_from_rgba(width, height, rgba)
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::{point, px, size};

    #[test]
    fn start_survives_a_screen_without_physical_size() {
        // wry's scale for an X screen that reports 0 mm wide.
        let scale = f64::INFINITY;
        let rect = start_rect();
        assert_eq!(
            rect.position.to_physical::<f64>(scale),
            wry::dpi::PhysicalPosition::new(0., 0.)
        );
        assert_eq!(
            rect.size.to_physical::<u32>(scale),
            wry::dpi::PhysicalSize::new(1, 1)
        );
    }

    #[test]
    fn x11_placement_matches_gpui_physical_edges() {
        let bounds = Bounds {
            origin: point(px(22.), px(225.)),
            size: size(px(531.), px(324.)),
        };
        let rect = x11_rect(bounds, 7. / 6.);
        assert_eq!(
            rect.position,
            wry::dpi::PhysicalPosition::new(26, 263).into()
        );
        assert_eq!(
            rect.size,
            wry::dpi::PhysicalSize::new(619u32, 378u32).into()
        );
    }
}
