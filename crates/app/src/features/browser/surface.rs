//! A web page drawn by the system's web view where GPUI lays this element
//! out. The browser card puts one in its body, the device panel one per
//! device tab and generative UI one per expanded HTML surface (sandboxed).
//! The native view sits above everything GPUI draws on Windows and Linux,
//! where it gives way to a toast over it (see `toasts.rs`); on macOS GPUI
//! draws over it. It hides while a screen or a dialog covers the window, and
//! it only exists while the surface is shown: a hidden page costs no web
//! process. A page an agent drives keeps running out of sight, until the
//! agent leaves it alone for [`PARKED_PAGE_IDLE`].

use std::cell::RefCell;
use std::rc::{Rc, Weak};

use gentle_core::browser::{PARKED_PAGE_IDLE, Profile};

#[cfg(target_os = "macos")]
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::v_flex;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::{Sandbox, external, native, page_background, pump_interval};
use crate::shared::button::ActionButton;
#[cfg(target_os = "macos")]
use crate::shared::floating;
use crate::shared::language;
use crate::shared::ui;

thread_local! {
    /// The GTK pump every live native view shares (see [`shared_pump`]).
    static PUMP: RefCell<Weak<Task<()>>> = const { RefCell::new(Weak::new()) };
}

/// A share of the one GTK pump: the first live view starts it, dropping the
/// last share stops it. One loop serves every view, so its cost doesn't
/// grow with the cards and device tabs open.
fn shared_pump(cx: &App) -> Rc<Task<()>> {
    PUMP.with(|pump| {
        if let Some(task) = pump.borrow().upgrade() {
            return task;
        }
        let task = Rc::new(cx.spawn(async move |cx| {
            loop {
                let app_active = cx.update(|cx| cx.active_window().is_some());
                // Only asked while no window is active: it costs a round trip.
                let every = pump_interval(app_active, !app_active && native::page_focused());
                cx.background_executor().timer(every).await;
                crate::shared::diagnostics::tick();
                native::pump();
            }
        }));
        *pump.borrow_mut() = Rc::downgrade(&task);
        task
    })
}

pub struct WebSurface {
    url: String,
    /// Runs before the page's own scripts, on every load.
    script: Option<String>,
    /// Set for a page the app serves itself, locked down (see [`Sandbox`]).
    sandbox: Option<Sandbox>,
    /// Where the page keeps its cookies and storage.
    profile: Profile,
    /// An agent drives it: out of sight it keeps its native view (and its
    /// page) instead of dropping them.
    live: bool,
    /// A screen covers the window: the native view must not show over it.
    covered: bool,
    /// Not on screen (the card is in the tray, the tab isn't active): no
    /// native view exists, unless it is live.
    hidden: bool,
    /// What the card around the page is painted with, from the back: its
    /// rounded corners show it (on macOS, where GPUI paints them).
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    card: Vec<Hsla>,
    /// The native web view, created after the surface is first laid out.
    view: Option<native::NativeView>,
    /// Stands for the web view where a headless window can't have one.
    #[cfg(all(test, target_os = "macos"))]
    hosted: Option<gpui_kit::NativeView>,
    /// The window the page was last drawn in.
    #[cfg(target_os = "macos")]
    window: Option<AnyWindowHandle>,
    /// A headless window cannot host a system web view. Record the placement
    /// calls at that boundary instead, including their visibility argument.
    #[cfg(test)]
    pub(crate) placements: Option<Rc<std::cell::Cell<(usize, bool)>>>,
    /// The toasts over the page at its last recorded placement.
    #[cfg(test)]
    pub(crate) under_toasts: Vec<Bounds<Pixels>>,
    /// The view is being built (see `place`).
    creating: bool,
    failed: Option<String>,
    /// This view's share of the GTK pump while a native view exists (Linux).
    _pump: Option<Rc<Task<()>>>,
    /// Paints behind each page the native view loads; see
    /// [`Self::paint_behind`].
    #[cfg(not(target_os = "macos"))]
    _painting: Option<Task<()>>,
    /// Ends the native view of a driven page out of sight once no operation
    /// reached it for [`PARKED_PAGE_IDLE`] (see [`Self::park`]).
    _parking: Option<Task<()>>,
    /// Re-places the view when the window moves (Windows hosts it in a popup
    /// positioned in screen coordinates).
    _window_moves: Option<Subscription>,
    /// Where new-window requests (`target="_blank"`) go; see
    /// [`Self::follow_popups`].
    popups: Option<super::Popups>,
    /// Where Esc the page didn't use goes; see [`Self::relay_escape`].
    escapes: Option<super::Escapes>,
    #[cfg(target_os = "macos")]
    pub(super) pane_leader: super::PaneLeaderSlot,
}

/// The size a page out of sight is laid out at (an agent's parked page).
const PARKED: (f32, f32) = (1280., 800.);

/// `url` as the native view may load it (see
/// [`gentle_core::web::loadable_url`]); says why when it may not.
fn loadable(url: &str) -> Option<String> {
    let page = gentle_core::web::loadable_url(url);
    if page.is_none() {
        eprintln!("gentle-shell-gpui: the browser won't load {url:?}: it isn't a valid URL");
    }
    page
}

impl WebSurface {
    pub(super) fn cursor_rect(&self) -> Option<[f64; 4]> {
        if self.hidden || self.covered {
            return None;
        }
        self.view.as_ref()?.screen_rect()
    }

    pub(crate) fn cursor_point(
        &self,
        window: &Window,
        captured: [f64; 4],
        viewport: [f64; 4],
    ) -> Option<(f64, f64)> {
        let point = gentle_core::browser::cursor_point(captured, self.cursor_rect()?, viewport)?;
        #[cfg(any(target_os = "macos", windows))]
        let view = self.view.as_ref()?;
        let active = window.is_window_active();
        #[cfg(target_os = "macos")]
        let active = active || view.visible_at(point.0, point.1);
        #[cfg(windows)]
        let active = active || view.popup_focused();
        (active || native::page_focused()).then_some(point)
    }

    pub fn new(url: String, script: Option<String>) -> Self {
        Self {
            url,
            script,
            sandbox: None,
            profile: Profile::Shared,
            live: false,
            covered: false,
            hidden: false,
            card: vec![ui::panel()],
            view: None,
            #[cfg(all(test, target_os = "macos"))]
            hosted: None,
            #[cfg(target_os = "macos")]
            window: None,
            #[cfg(test)]
            placements: None,
            #[cfg(test)]
            under_toasts: Vec::new(),
            creating: false,
            failed: None,
            _pump: None,
            #[cfg(not(target_os = "macos"))]
            _painting: None,
            _parking: None,
            _window_moves: None,
            popups: None,
            escapes: None,
            #[cfg(target_os = "macos")]
            pane_leader: Default::default(),
        }
    }

    /// Send what the page asks to open in a new window (`target="_blank"`,
    /// `window.open`) to `popups`: the browser card loads it in place, as it
    /// has no other window and an agent following a link must land somewhere
    /// it can see. Takes effect on the next native view.
    pub fn follow_popups(&mut self, popups: super::Popups) {
        self.popups = Some(popups);
    }

    /// What the native view does when the page asks for a new window, for
    /// tests (a headless window has no native view).
    #[cfg(test)]
    pub(crate) fn request_popup(&self, url: &str) {
        if let Some(popups) = &self.popups {
            let _ = popups.try_send(url.to_string());
        }
    }

    /// Send Esc the page didn't use to `escapes` (the browser card restores
    /// itself): the web view keeps the keyboard, so it never reaches the
    /// app otherwise. Takes effect on the next native view.
    pub fn relay_escape(&mut self, escapes: super::Escapes) {
        self.escapes = Some(escapes);
    }

    /// Bind (or rebind) the page's pane leader: the live native view, if
    /// any, watches the page now; later views do when they are built.
    #[cfg(target_os = "macos")]
    pub(super) fn set_pane_leader(&mut self, leader: super::PaneLeader) {
        *self.pane_leader.borrow_mut() = Some(leader);
        if let Some(view) = self.view.as_mut() {
            view.watch_pane_leader(self.pane_leader.clone());
        }
    }

    /// The page has the keyboard (it was clicked).
    pub fn has_keyboard(&self) -> bool {
        self.view.as_ref().is_some_and(|view| view.has_keyboard())
    }

    /// The colors of the card around the page, one over the other.
    pub fn set_card(&mut self, card: Vec<Hsla>) {
        self.card = card;
    }

    /// An isolated page served by `sandbox`, starting at `url` (one of its
    /// [`super::sandbox_url`]s).
    pub fn sandboxed(url: String, sandbox: Sandbox) -> Self {
        Self {
            sandbox: Some(sandbox),
            ..Self::new(url, None)
        }
    }

    pub fn profile(&self) -> &Profile {
        &self.profile
    }

    /// Keep the page's data in `profile`: a different one starts the page
    /// again in that store.
    pub fn set_profile(&mut self, profile: Profile, cx: &mut Context<Self>) {
        if self.profile != profile {
            self.profile = profile;
            #[cfg(target_os = "macos")]
            self.release_keyboard(cx);
            self.view = None;
            self._pump = None;
            self.failed = None;
            cx.notify();
        }
    }

    /// While live, hiding keeps the page running out of sight.
    pub fn set_live(&mut self, live: bool, cx: &mut Context<Self>) {
        self.live = live;
        if !live && self.hidden {
            self.hide(cx);
        }
    }

    /// The page runs: its native view exists.
    pub fn is_running(&self) -> bool {
        self.view.is_some()
    }

    /// Make sure the page runs, even out of sight (an agent drives it): a
    /// view is built at [`PARKED`] size when none exists. Every agent
    /// operation starts here, so out of sight it restarts the parking time.
    pub fn ensure_running(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.hidden {
            self.park(cx);
        }
        if self.view.is_some() || self.creating || self.failed.is_some() {
            return;
        }
        let (w, h) = PARKED;
        self.build(
            Bounds::new(point(px(0.), px(0.)), size(px(w), px(h))),
            false,
            window,
            cx,
        );
    }

    /// Why the page can't run, if it can't.
    pub fn failure(&self) -> Option<&str> {
        self.failed.as_deref()
    }

    /// What the page's room says when it can't run. On Wayland that is
    /// always why, read while drawing so it follows the interface language.
    pub(super) fn failure_note(&self, cx: &App) -> Option<String> {
        let error = self.failed.as_ref()?;
        Some(if external::window_on_wayland(cx) {
            language::text(cx, "browser.needs_x11")
        } else {
            error.clone()
        })
    }

    /// Run `script`; `done` gets its value as JSON. False when no view runs.
    pub fn evaluate_with(&self, script: &str, done: impl Fn(String) + Send + 'static) -> bool {
        match &self.view {
            Some(view) => {
                view.evaluate_with(script, done);
                true
            }
            None => false,
        }
    }

    /// A PNG of the page; false when no view runs.
    pub fn screenshot(&self, done: super::Shot) -> bool {
        match &self.view {
            Some(view) => {
                view.screenshot(done);
                true
            }
            None => false,
        }
    }

    /// Forget the profile's website data (signs the page out).
    pub fn clear_data(&mut self, cx: &mut Context<Self>) {
        if let Some(view) = &self.view {
            view.clear_data();
            view.reload();
        }
        cx.notify();
    }

    /// Run `script` in the page, if its view exists (nothing otherwise: a
    /// view built later loads the page afresh).
    pub fn evaluate(&self, script: &str) {
        if let Some(view) = &self.view {
            view.evaluate(script);
        }
    }

    /// The page went to `url` by itself (an agent's click, a redirect): a
    /// view built later starts there instead of where it was last sent.
    pub fn follow(&mut self, url: String) {
        self.url = url;
    }

    /// Show `url`, or reload when it is already showing. A URL no web view
    /// can parse keeps the current page.
    pub fn navigate(&mut self, url: String, cx: &mut Context<Self>) {
        let Some(page) = loadable(&url) else { return };
        if let Some(view) = &self.view {
            if url == self.url {
                view.reload();
            } else {
                view.load_url(&page);
            }
        }
        self.url = url;
        cx.notify();
    }

    /// Load `url` even when it is the address showing (an agent's `goto`
    /// after a form posted there, a link opening in a new window): a
    /// fresh GET, not a reload. A URL no web view can parse keeps the
    /// current page.
    pub fn load(&mut self, url: String, cx: &mut Context<Self>) {
        let Some(page) = loadable(&url) else { return };
        if let Some(view) = &self.view {
            view.load_url(&page);
        }
        self.url = url;
        cx.notify();
    }

    pub fn reload(&mut self, cx: &mut Context<Self>) {
        if let Some(view) = &self.view {
            view.reload();
        }
        cx.notify();
    }

    /// Something opened or closed over the page (a screen, a dialog), or
    /// its element stopped being drawn (another tab). Covering hides the
    /// native view right away, without waiting for a frame that may never
    /// draw this element; uncovering shows it at the next placement.
    pub fn set_covered(&mut self, covered: bool, cx: &mut Context<Self>) {
        if self.covered != covered {
            self.covered = covered;
            if covered && let Some(view) = &mut self.view {
                view.conceal();
            }
            #[cfg(target_os = "macos")]
            {
                if covered {
                    self.release_keyboard(cx);
                }
                // The workspace finds out what covers a page while it draws,
                // when a notification asks for no other frame: this one does,
                // as the page shows or hides by being drawn or not.
                let this = cx.weak_entity();
                cx.defer(move |cx| {
                    let _ = this.update(cx, |_, cx| cx.notify());
                });
            }
            cx.notify();
        }
    }

    /// Host a page with no web view in it, as a headless window can; its
    /// focus is what a click in the page takes.
    #[cfg(all(test, target_os = "macos"))]
    pub(crate) fn host_test_page(&mut self, window: &mut Window, cx: &mut App) -> FocusHandle {
        // SAFETY: the test platform never reads the view it is given.
        let page = unsafe { gpui_kit::NativeView::new(std::ptr::NonNull::dangling(), window, cx) }
            .unwrap();
        native::know_page(&page, cx);
        let focus = page.focus_handle(cx);
        self.hosted = Some(page);
        focus
    }

    /// The page as GPUI hosts it.
    #[cfg(target_os = "macos")]
    fn page(&self) -> Option<&gpui_kit::NativeView> {
        #[cfg(test)]
        if self.hosted.is_some() {
            return self.hosted.as_ref();
        }
        self.view.as_ref()?.page()
    }

    /// The page is about to hide or go: if it has the keyboard by the end of
    /// this update, the app gets it back.
    #[cfg(target_os = "macos")]
    fn release_keyboard(&self, cx: &mut App) {
        let (Some(page), Some(window)) = (self.page(), self.window) else {
            return;
        };
        let focus = page.focus_handle(cx);
        cx.defer(move |cx| {
            let _ = window.update(cx, |_, window, cx| {
                if focus.is_focused(window) {
                    native::reclaim_keyboard(window, cx);
                }
            });
        });
    }

    #[cfg(test)]
    pub(crate) fn is_covered(&self) -> bool {
        self.covered
    }

    /// Off screen: drop the native view, and the web process behind it,
    /// unless an agent drives the page (then it only hides, see
    /// [`Self::park`]). Showing it again builds a fresh view on the current
    /// URL.
    pub fn hide(&mut self, cx: &mut Context<Self>) {
        self.hidden = true;
        #[cfg(target_os = "macos")]
        self.release_keyboard(cx);
        if self.live {
            if let Some(view) = &mut self.view {
                view.conceal();
            }
            self.park(cx);
        } else {
            self.view = None;
            self._pump = None;
            self._parking = None;
        }
        cx.notify();
    }

    pub fn show(&mut self, cx: &mut Context<Self>) {
        self.hidden = false;
        self._parking = None;
        cx.notify();
    }

    /// A driven page out of sight keeps its web process only while its
    /// agent uses it: [`PARKED_PAGE_IDLE`] after now (the last operation, or
    /// the moment it left the screen) with nothing else reaching it, the view
    /// goes. Agents seldom `release` or `close` what they opened, and a
    /// forgotten page's process can grow to gigabytes. The page stays driven
    /// and keeps its address: the next operation builds a fresh view there.
    fn park(&mut self, cx: &mut Context<Self>) {
        self._parking = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(PARKED_PAGE_IDLE).await;
            let _ = this.update(cx, |surface, cx| {
                if surface.hidden && surface.view.take().is_some() {
                    surface._pump = None;
                    cx.notify();
                }
            });
        }));
    }

    /// Place the native view over this element. The first call builds it in
    /// a task instead: that runs outside GPUI's update, which matters because
    /// WebView2 pumps the thread's messages while it starts and GPUI's window
    /// procedure would re-enter a borrowed window and abort the app.
    fn place(&mut self, bounds: Bounds<Pixels>, window: &Window, cx: &mut Context<Self>) {
        if self.failed.is_some() || self.creating || self.hidden {
            return;
        }
        // A page under a toast is clipped around it where the system can
        // (Linux), and hidden on Windows. On macOS the toast floats over it.
        #[cfg(any(test, not(target_os = "macos")))]
        let toasts = super::toasts::toasts_over(bounds, window, cx);
        #[cfg(any(test, not(target_os = "macos")))]
        let visible = !self.covered && (!cfg!(target_os = "windows") || toasts.is_empty());
        #[cfg(test)]
        if let Some(placements) = &self.placements {
            placements.set((placements.get().0 + 1, visible));
            self.under_toasts = toasts;
            return;
        }
        // GPUI places it where it is drawn.
        #[cfg(target_os = "macos")]
        if self.view.is_some() {
            return;
        }
        #[cfg(not(target_os = "macos"))]
        if let Some(view) = &mut self.view {
            #[cfg(target_os = "linux")]
            let visible = visible && (toasts.is_empty() || native::can_clip());
            view.place(window, bounds, visible);
            #[cfg(target_os = "linux")]
            view.clip(window.scale_factor(), bounds, &toasts);
            return;
        }
        self.build(bounds, true, window, cx);
    }

    /// Put behind each page that loads what its color scheme asks for (see
    /// [`super::loaded_background`]): until then the card's color shows, so
    /// opening one doesn't flash white. Returns where the native view says
    /// that a page loaded.
    #[cfg(not(target_os = "macos"))]
    fn paint_behind(&mut self, cx: &mut Context<Self>) -> async_channel::Sender<super::Paint> {
        let (paint, paints) = async_channel::unbounded();
        let answers = paint.clone();
        self._painting = Some(cx.spawn(async move |this, cx| {
            // An answer that a page gave late isn't for the next one.
            let mut page = 0;
            while let Ok(step) = paints.recv().await {
                let answers = answers.clone();
                if matches!(step, super::Paint::Started) {
                    page += 1;
                }
                let painted = this.update(cx, |surface, _| {
                    let Some(view) = &surface.view else { return };
                    match step {
                        super::Paint::Started => view.set_background(page_background()),
                        super::Paint::Loaded => {
                            view.evaluate_with(super::SCHEME_SCRIPT, move |scheme| {
                                let _ = answers.try_send(super::Paint::Scheme(page, scheme));
                            });
                        }
                        super::Paint::Scheme(of, scheme) if of == page => view
                            .set_background(super::loaded_background(&scheme, page_background())),
                        super::Paint::Scheme(..) => {}
                    }
                });
                if painted.is_err() {
                    break;
                }
            }
        }));
        paint
    }

    /// Build the native view in a task, then place it at `bounds` (shown when
    /// `shown`, the next frame places a shown one anyway).
    fn build(
        &mut self,
        bounds: Bounds<Pixels>,
        #[cfg_attr(target_os = "macos", allow(unused_variables))] shown: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let host = match native::host(window) {
            Ok(host) => host,
            Err(error) => {
                self.failed = Some(error);
                cx.notify();
                return;
            }
        };
        self.creating = true;
        let url = self.url.clone();
        // A page no web view can parse opens blank; its address stays.
        let page = loadable(&url).unwrap_or_else(|| "about:blank".into());
        let script = self.script.clone();
        let sandbox = self.sandbox.clone();
        let profile = self.profile.clone();
        // WebKit on macOS already puts white behind a page. The app's own
        // pages (a sandbox's) are made for the card's color.
        #[cfg(not(target_os = "macos"))]
        let paint = sandbox.is_none().then(|| self.paint_behind(cx));
        let relays = super::Relays {
            popups: self.popups.clone(),
            escapes: self.escapes.clone(),
            #[cfg(not(target_os = "macos"))]
            paint,
        };
        let background = page_background();
        let handle = window.window_handle();
        cx.spawn(async move |this, cx| {
            let view = native::NativeView::new(
                host,
                &page,
                background,
                script.as_deref(),
                sandbox.as_ref(),
                &profile,
                relays,
            );
            // A surface dropped meanwhile drops the view, and its popup with
            // it; one hidden meanwhile (and not driven) drops it right here.
            let _ = handle.update(cx, |_, window, cx| {
                let _ = this.update(cx, |surface, cx| {
                    surface.creating = false;
                    if surface.hidden && !surface.live {
                        return;
                    }
                    #[cfg(target_os = "macos")]
                    let view = view.and_then(|mut view| {
                        view.attach(bounds.size, window, cx)?;
                        Ok(view)
                    });
                    match view {
                        Ok(mut view) => {
                            #[cfg(target_os = "macos")]
                            if surface.pane_leader.borrow().is_some() {
                                view.watch_pane_leader(surface.pane_leader.clone());
                            }
                            // The page moved on while the view was starting.
                            if surface.url != url
                                && let Some(page) = loadable(&surface.url)
                            {
                                view.load_url(&page);
                            }
                            // A parked page gets its size right away; a shown
                            // one is placed by the next frame.
                            #[cfg(not(target_os = "macos"))]
                            if !shown {
                                view.place(window, bounds, false);
                            }
                            surface.view = Some(view);
                            // GTK's loop only needs pumping while a view
                            // exists; `hide` drops the pump with the view.
                            if native::NEEDS_PUMP {
                                surface._pump = Some(shared_pump(cx));
                            }
                        }
                        Err(error) => surface.failed = Some(error),
                    }
                    cx.notify();
                });
            });
        })
        .detach();
    }
}

/// `color` in the corners of a page GPUI draws over, outside their curve. The
/// opening GPUI leaves for the page is a rectangle and the page itself is
/// rounded, so what is behind the window's contents shows there until each
/// layer of the window is painted again. A frame with the page's curve
/// inside, cut to the page.
#[cfg(target_os = "macos")]
fn corners(color: Hsla) -> Div {
    let radius = px(floating::BODY_RADIUS);
    div().absolute().inset_0().overflow_hidden().child(
        div()
            .absolute()
            .inset(-radius)
            .rounded(radius * 2.)
            .border(radius)
            .border_color(color),
    )
}

impl Render for WebSurface {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self._window_moves.is_none() {
            self._window_moves = Some(cx.observe_window_bounds(window, |_, _, cx| cx.notify()));
            #[cfg(target_os = "macos")]
            cx.on_release(|surface, cx| surface.release_keyboard(cx))
                .detach();
        }
        #[cfg(target_os = "macos")]
        {
            self.window = Some(window.window_handle());
            native::remember_app_focus(window, cx);
        }
        let this = cx.entity();
        let note = self.failure_note(cx);
        // A page of its own also works outside the app; one the app serves
        // or scripts (an HTML panel, a device's viewer) doesn't.
        let outside = (self.sandbox.is_none() && self.script.is_none()).then(|| self.url.clone());
        let built = self.view.is_some();
        #[cfg(test)]
        let built = built || self.placements.is_some();
        #[cfg(target_os = "macos")]
        let page = self
            .page()
            .filter(|_| !self.covered && !self.hidden)
            .map(|page| {
                // A theme's scene is painted between the window and the card:
                // not seen through these few pixels, but nor is the desktop.
                let ground = match crate::shared::backdrop::shown(cx) {
                    Some(_) => cx.theme().background.alpha(1.),
                    None => cx.theme().background,
                };
                div()
                    .absolute()
                    .inset_0()
                    .child(page.clone())
                    .child(corners(ground))
                    .children(self.card.iter().map(|color| corners(*color)))
            });
        #[cfg(not(target_os = "macos"))]
        let page: Option<Div> = None;
        let place = move |bounds, window: &mut Window, cx: &mut App| {
            this.update(cx, |surface, cx| surface.place(bounds, window, cx));
        };
        let placement = if built && cfg!(target_os = "macos") && self.covered {
            // GPUI hides the page of an element it doesn't draw.
            canvas(|_, _, _| {}, |_, _, _, _| {})
        } else if built {
            // Paint after the workspace's coverage pass: the last frame of a
            // dismissed tooltip or dialog must itself reveal this live view.
            canvas(
                |_, _, _| {},
                move |bounds, _, window, cx| place(bounds, window, cx),
            )
        } else {
            // Start the initial build during layout as before. Its completion
            // (or a host error) notifies the element to render the result.
            canvas(place, |_, _, _, _| {})
        };
        div()
            .size_full()
            .relative()
            .child(placement.absolute().inset_0())
            .children(page)
            .when_some(note, |d, note| {
                d.child(
                    v_flex()
                        .absolute()
                        .inset_0()
                        .items_center()
                        .justify_center()
                        .gap_3()
                        .p_4()
                        .text_size(rems(12. / 16.))
                        .text_color(ui::muted())
                        // As wide as the page at most, so it wraps.
                        .child(
                            div()
                                .debug_selector(|| "page-failure".into())
                                .w_full()
                                .max_w(rems(36.))
                                .text_center()
                                .child(note),
                        )
                        .when_some(outside, |d, url| {
                            d.child(
                                div().debug_selector(|| "page-failure-open".into()).child(
                                    ActionButton::new("page-failure-open")
                                        .small()
                                        .outline()
                                        .label(language::text(cx, "browser.open_external"))
                                        .on_click(move |_, _, cx| external::open(&url, cx)),
                                ),
                            )
                        }),
                )
            })
    }
}
