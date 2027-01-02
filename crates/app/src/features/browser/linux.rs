//! The in-app browser on Linux: WebKitGTK as a child of the app's X11 window.
//! GPUI hands out an XCB handle and `wry` takes an Xlib one; both name the
//! same X window. GTK must be initialized once and its loop pumped while a
//! web view exists (one task shared by every view calls `pump`). Under a
//! Wayland session the window runs on XWayland (`platform::display`), and GTK
//! is kept on X11 too; Wayland has no child windows, so with a window left on
//! Wayland pages open outside the app (`external::window_on_wayland`).

use std::cell::{Cell, OnceCell, RefCell};
use std::ffi::c_ulong;

use gentle_core::browser::Profile;
use std::sync::LazyLock;

use x11rb::connection::Connection as _;
// Unified in by GPUI's Linux platform (x11rb's `xfixes` needs `shape`).
use x11rb::protocol::shape::{ConnectionExt as _, SK, SO};
use x11rb::protocol::xproto::{ClipOrdering, ConnectionExt as _, Rectangle, Window as XWindow};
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
    /// A connection of its own, to ask X where the keyboard is and to shape a
    /// page's window; opened on first use (nothing if X can't be reached).
    static X: OnceCell<Option<RustConnection>> = const { OnceCell::new() };
    /// The window that last had the keyboard and whether it was the app's: the
    /// keyboard rarely moves between pump ticks.
    static LAST_FOCUS: Cell<Option<(XWindow, bool)>> = const { Cell::new(None) };
}

fn connect() -> Option<RustConnection> {
    x11rb::connect(None).ok().map(|(conn, _)| conn)
}

/// Whether X can be asked to cut toasts out of a page. The app doesn't
/// outlive the X server, so an open connection stays good.
pub(super) fn can_clip() -> bool {
    X.with(|x| x.get_or_init(connect).is_some())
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
        let Some(conn) = x.get_or_init(connect) else {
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
        _ => return Err("The browser could not find the app's X11 window.".into()),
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
    /// What is left of its window around the toasts over it; `None` while
    /// none is.
    clipped: Option<Vec<[i32; 4]>>,
    /// It moved or showed since it was clipped.
    reclip: bool,
}

impl NativeView {
    pub(super) fn screen_rect(&self) -> Option<[f64; 4]> {
        if !self.placed?.2 {
            return None;
        }
        let child = x_window(&self.webview)?;
        X.with(|x| {
            let conn = x.get_or_init(connect).as_ref()?;
            let geometry = conn.get_geometry(child).ok()?.reply().ok()?;
            let pos = conn
                .translate_coordinates(child, geometry.root, 0, 0)
                .ok()?
                .reply()
                .ok()?;
            Some([
                pos.dst_x.into(),
                pos.dst_y.into(),
                geometry.width.into(),
                geometry.height.into(),
            ])
        })
    }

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
            clipped: None,
            reclip: false,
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
        self.reclip = true;
    }

    /// Cut the toasts (window coordinates) out of the view's X window, so
    /// they show and take clicks there; the whole window again without any.
    pub(super) fn clip(&mut self, scale: f32, bounds: Bounds<Pixels>, toasts: &[Bounds<Pixels>]) {
        let rect = x11_rect(bounds, scale);
        let position = rect.position.to_physical::<i32>(1.);
        let size = rect.size.to_physical::<i32>(1.);
        let toasts: Vec<_> = toasts
            .iter()
            .map(|t| [t.left(), t.top(), t.right(), t.bottom()].map(f32::from))
            .collect();
        let holes = gentle_core::browser::toast_holes(
            [position.x, position.y, size.width, size.height],
            &toasts,
            scale,
        );
        let kept = (!holes.is_empty()).then(|| around([size.width, size.height], &holes));
        let reclip = std::mem::take(&mut self.reclip);
        if (kept != self.clipped || (reclip && kept.is_some()))
            && let Some(window) = x_window(&self.webview)
        {
            shape(window, kept.as_deref());
            self.clipped = kept;
        }
    }

    pub(super) fn load_url(&self, url: &str) {
        let _ = self.webview.load_url(url);
    }

    pub(super) fn reload(&self) {
        let _ = self.webview.reload();
    }

    /// The color behind the page.
    pub(super) fn set_background(&self, color: (u8, u8, u8, u8)) {
        let _ = self.webview.set_background_color(color);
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

/// A view of `size` minus `holes`, as rectangles (`[x, y, width, height]`).
fn around(size: [i32; 2], holes: &[[i32; 4]]) -> Vec<[i32; 4]> {
    use gtk::cairo::{RectangleInt, Region};
    let region = Region::create_rectangle(&RectangleInt::new(0, 0, size[0], size[1]));
    for &[x, y, width, height] in holes {
        // Fails only when cairo is out of memory; the hole then stays shut.
        let _ = region.subtract_rectangle(&RectangleInt::new(x, y, width, height));
    }
    (0..region.num_rectangles())
        .map(|i| {
            let r = region.rectangle(i);
            [r.x(), r.y(), r.width(), r.height()]
        })
        .collect()
}

/// The X window `wry` put the view in: its GTK toplevel's.
fn x_window(webview: &wry::WebView) -> Option<XWindow> {
    use gtk::glib::translate::ToGlibPtr as _;
    use gtk::prelude::WidgetExt as _;
    use wry::WebViewExtUnix as _;
    unsafe extern "C" {
        // In libgdk-3, which GTK links; the `gdkx11` crate isn't ours.
        fn gdk_x11_window_get_xid(window: *mut gtk::gdk::ffi::GdkWindow) -> c_ulong;
    }
    let window = webview.webview().toplevel()?.window()?;
    // SAFETY: a live GDK window, on X11 (the only backend GTK may use here).
    let id = unsafe { gdk_x11_window_get_xid(window.to_glib_none().0) };
    Some(id as XWindow)
}

/// Limit what `window` shows and where it takes the pointer to `kept`, or
/// lift the limit. Asked of X itself: GDK's `shape_combine_region` does
/// nothing on the foreign window `wry` wraps.
fn shape(window: XWindow, kept: Option<&[[i32; 4]]>) {
    X.with(|x| {
        let Some(conn) = x.get_or_init(connect) else {
            return;
        };
        let rectangles: Vec<Rectangle> = kept
            .unwrap_or_default()
            .iter()
            .map(|&[x, y, width, height]| Rectangle {
                x: x as i16,
                y: y as i16,
                width: width as u16,
                height: height as u16,
            })
            .collect();
        for kind in [SK::BOUNDING, SK::INPUT] {
            // A window already gone leaves nothing to shape.
            let _ = match kept {
                Some(_) => conn
                    .shape_rectangles(
                        SO::SET,
                        kind,
                        ClipOrdering::UNSORTED,
                        window,
                        0,
                        0,
                        &rectangles,
                    )
                    .map(|_| ()),
                None => conn
                    .shape_mask(SO::SET, kind, window, 0, 0, x11rb::NONE)
                    .map(|_| ()),
            };
        }
        let _ = conn.flush();
    });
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
    fn a_view_keeps_everything_but_the_holes() {
        assert_eq!(around([100, 80], &[]), vec![[0, 0, 100, 80]]);
        assert_eq!(
            around([100, 80], &[[60, 10, 40, 20]]),
            vec![[0, 0, 100, 10], [0, 10, 60, 20], [0, 30, 100, 50]]
        );
        assert!(around([100, 80], &[[0, 0, 100, 80]]).is_empty());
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
