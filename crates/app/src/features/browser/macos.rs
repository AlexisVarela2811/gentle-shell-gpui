//! The in-app browser on macOS: WKWebView in a view GPUI composites under
//! what it draws ([`gpui_kit::NativeView`]), so a toast floats over the page.
//! GPUI decides where that view is, whether it shows and, by its own focus,
//! whether it has the keyboard; the page only fills it.

use std::collections::HashMap;
use std::ptr::NonNull;
use std::rc::Rc;

use gentle_core::browser::Profile;

use gpui_kit::{
    App, FocusHandle, Focusable as _, Global, Pixels, Size, WeakFocusHandle, Window, WindowId,
};
use objc2::rc::Retained;
use objc2::{MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{NSAutoresizingMaskOptions, NSView};
use objc2_foundation::NSSize;
use raw_window_handle::{
    AppKitWindowHandle, HandleError, HasWindowHandle, RawWindowHandle, WindowHandle,
};

/// AppKit runs the web view's loop itself.
pub(super) const NEEDS_PUMP: bool = false;

pub(super) fn pump() {}

pub(super) fn page_focused() -> bool {
    false
}

/// The window's content view, which the web view is added to.
pub(super) struct Host(NonNull<std::ffi::c_void>);

impl HasWindowHandle for Host {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        let raw = RawWindowHandle::AppKit(AppKitWindowHandle::new(self.0));
        // SAFETY: the app's window outlives the web view.
        Ok(unsafe { WindowHandle::borrow_raw(raw) })
    }
}

pub(super) fn host(window: &Window) -> Result<Host, String> {
    // GPUI's own `Window::window_handle` shadows the trait's.
    match HasWindowHandle::window_handle(window).map(|handle| handle.as_raw()) {
        Ok(RawWindowHandle::AppKit(handle)) => Ok(Host(handle.ns_view)),
        _ => Err("The browser could not find the app's window.".into()),
    }
}

define_class!(
    /// The view GPUI places, with the page inside. In full screen WebKit
    /// swaps the page for a placeholder of its own in here, so GPUI sizes
    /// and hides that one and never the page in WebKit's window.
    // SAFETY: NSView has no subclassing requirements this breaks.
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    struct PageFrame;

    impl PageFrame {
        #[unsafe(method(acceptsFirstResponder))]
        fn accepts_first_responder(&self) -> bool {
            true
        }

        /// GPUI gives the keyboard to this view: it is the page's.
        #[unsafe(method(becomeFirstResponder))]
        fn become_first_responder(&self) -> bool {
            match (self.window(), self.subviews().firstObject()) {
                (Some(window), Some(page)) => window.makeFirstResponder(Some(&page)),
                _ => false,
            }
        }
    }
);

impl PageFrame {
    /// Rounded to the card body's corners, which GPUI paints around it.
    fn new(main: MainThreadMarker) -> Retained<Self> {
        // SAFETY: NSView's plain initializer.
        let frame: Retained<Self> = unsafe { msg_send![Self::alloc(main), init] };
        frame.setWantsLayer(true);
        if let Some(layer) = frame.layer() {
            layer.setCornerRadius(crate::shared::floating::BODY_RADIUS as f64);
            layer.setMasksToBounds(true);
        }
        frame
    }

    /// Put `page` in here, filling it at any size.
    fn hold(&self, page: &NSView) {
        self.addSubview(page);
        page.setFrame(self.bounds());
        page.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewWidthSizable
                | NSAutoresizingMaskOptions::ViewHeightSizable,
        );
    }
}

pub(super) struct NativeView {
    _leader: Option<LeaderMonitor>,
    /// GPUI's hold on `frame`, once attached. Dropping it takes the frame
    /// out of the window, so it goes before the page.
    hosted: Option<gpui_kit::NativeView>,
    frame: Retained<PageFrame>,
    /// Shared with what waits for WebKit to be done with a page in full
    /// screen: its drop.
    webview: Rc<wry::WebView>,
}

impl NativeView {
    pub(super) fn visible_at(&self, x: f64, y: f64) -> bool {
        use wry::WebViewExtMacOS as _;
        self.webview
            .webview()
            .window()
            .is_some_and(|w| crate::features::screen::visible_at(w.windowNumber() as u64, x, y))
    }

    // AppKit uses bottom-left global points; screen input uses Quartz's top-left.
    pub(super) fn screen_rect(&self) -> Option<[f64; 4]> {
        use wry::WebViewExtMacOS as _;
        // WebKit can leave a placeholder in the card while the page is fullscreen.
        let page = self.webview.webview();
        let window = page.window()?;
        if page.isHiddenOrHasHiddenAncestor() || !window.isVisible() {
            return None;
        }
        let rect = window.convertRectToScreen(page.convertRect_toView(page.bounds(), None));
        let height = core_graphics::display::CGDisplay::main()
            .bounds()
            .size
            .height;
        Some([
            rect.origin.x,
            height - rect.origin.y - rect.size.height,
            rect.size.width,
            rect.size.height,
        ])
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
        use wry::WebViewBuilderExtDarwin as _;
        let main = MainThreadMarker::new().ok_or("The browser needs the main thread.")?;
        let builder = wry::WebViewBuilder::new()
            .with_url(url)
            // Runs before the page's own scripts (a device panel names its device).
            .with_initialization_script(script.unwrap_or_default())
            .with_background_color(background)
            .with_visible(false);
        // Each profile is a WebKit data store of its own (macOS 14 and later;
        // earlier, WebKit only has the default one).
        let builder = if profile.is_private() {
            builder.with_incognito(true)
        } else if profile.is_shared() {
            builder
        } else {
            builder.with_data_store_identifier(profile.store_id())
        };
        let builder = super::relay(builder, relays);
        let webview = match sandbox {
            Some(sandbox) => super::isolate(builder, sandbox),
            None => builder,
        }
        .build_as_child(&host)
        .map_err(|error| format!("The browser could not start: {error}"))?;
        Ok(Self {
            _leader: None,
            hosted: None,
            frame: PageFrame::new(main),
            webview: Rc::new(webview),
        })
    }

    /// Hand the page to GPUI, which hides it until it is drawn as an element
    /// ([`Self::page`]) and leaves it at `size` until then: a page an agent
    /// drives out of sight is laid out at that size.
    pub(super) fn attach(
        &mut self,
        size: Size<Pixels>,
        window: &mut Window,
        cx: &mut App,
    ) -> Result<(), String> {
        use wry::WebViewExtMacOS as _;
        self.frame.setFrameSize(NSSize::new(
            size.width.as_f32().max(1.) as f64,
            size.height.as_f32().max(1.) as f64,
        ));
        // wry built it hidden in GPUI's view; from here only the frame hides.
        self.frame.hold(&self.webview.webview());
        let _ = self.webview.set_visible(true);
        let frame = NonNull::from(&*self.frame).cast();
        // SAFETY: a live NSView in no other view, which only GPUI places,
        // hides and moves from here on.
        let hosted = unsafe { gpui_kit::NativeView::new(frame, window, cx) }
            .map_err(|error| format!("The browser could not start: {error}"))?;
        let (r, g, b, _) = super::page_background();
        hosted.set_background(gpui_kit::rgb(u32::from_be_bytes([0, r, g, b])), cx);
        know_page(&hosted, cx);
        self.hosted = Some(hosted);
        Ok(())
    }

    /// The page as GPUI draws it; `None` until it is attached.
    pub(super) fn page(&self) -> Option<&gpui_kit::NativeView> {
        self.hosted.as_ref()
    }

    /// WebKit has the page: an element went full screen (a video's own
    /// button), so the page is in a window of WebKit's and a placeholder sits
    /// where it was in the app's, until the page leaves full screen.
    fn in_full_screen(&self) -> bool {
        use wry::WebViewExtMacOS as _;
        full_screen_state(&*self.webview.webview()) != 0
    }

    /// Watch the page for the surface's leader binding (read at each key,
    /// so a rebind needs no new monitor).
    pub(super) fn watch_pane_leader(&mut self, leader: super::PaneLeaderSlot) {
        if self._leader.is_none() {
            self._leader = LeaderMonitor::install(&self.webview, leader);
        }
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

    /// Run `script`; `done` gets its value as JSON (nothing if it never ran).
    pub(super) fn evaluate_with(&self, script: &str, done: impl Fn(String) + Send + 'static) {
        let _ = self.webview.evaluate_script_with_callback(script, done);
    }

    /// The page as WebKit draws it, as PNG bytes.
    pub(super) fn screenshot(&self, done: super::Shot) {
        use objc2::msg_send;
        use objc2::runtime::AnyObject;
        use objc2_app_kit::NSImage;
        use objc2_foundation::NSError;
        use wry::WebViewExtMacOS as _;

        let done = std::cell::RefCell::new(Some(done));
        let block = block2::RcBlock::new(move |image: *mut NSImage, _error: *mut NSError| {
            let Some(done) = done.borrow_mut().take() else {
                return;
            };
            // SAFETY: WebKit hands a live NSImage (or null) for the call.
            let tiff = unsafe { image.as_ref() }.and_then(|image| image.TIFFRepresentation());
            done(match tiff {
                Some(data) => super::png_from(&data.to_vec()),
                None => Err("WebKit gave no picture of the page".into()),
            });
        });
        let webview = self.webview.webview();
        // SAFETY: a nil configuration snapshots what the view shows; the
        // block is copied by WebKit and called once on the main thread.
        unsafe {
            let _: () = msg_send![
                &*webview,
                takeSnapshotWithConfiguration: std::ptr::null::<AnyObject>(),
                completionHandler: &*block
            ];
        }
    }

    /// Forget the profile's cookies, storage and caches.
    pub(super) fn clear_data(&self) {
        let _ = self.webview.clear_all_browsing_data();
    }

    /// The page is about to hide, which GPUI does once it isn't drawn: a
    /// page in full screen has to leave it, as WebKit's window would stay.
    pub(super) fn conceal(&mut self) {
        if !self.in_full_screen() {
            return;
        }
        use wry::WebViewExtMacOS as _;
        let page = self.webview.webview();
        leave_full_screen(&*page);
        // WebKit leaves a page it was asked to take out in no view at all.
        let (frame, back) = (self.frame.clone(), page.clone());
        after_full_screen(page, move || {
            // SAFETY: asked on the main thread; the superview is retained.
            if unsafe { back.superview() }.is_none() {
                frame.hold(&back);
            }
        });
    }

    /// The page has the keyboard: a click in it made it the window's first
    /// responder.
    pub(super) fn has_keyboard(&self) -> bool {
        use wry::WebViewExtMacOS as _;
        let view = self.webview.webview();
        let Some(window) = view.window() else {
            return false;
        };
        page_is_responder(&view, &window)
    }
}

fn page_is_responder(view: &objc2_app_kit::NSView, window: &objc2_app_kit::NSWindow) -> bool {
    window.firstResponder().is_some_and(|responder| {
        responder
            .downcast_ref::<objc2_app_kit::NSView>()
            .is_some_and(|focused| std::ptr::eq(focused, view) || focused.isDescendantOf(view))
    })
}

/// An input method is composing in the page (it has marked text): the keys,
/// an unmodified leader included, are the input method's.
fn composing(window: &objc2_app_kit::NSWindow) -> bool {
    use objc2::runtime::NSObjectProtocol as _;
    window.firstResponder().is_some_and(|responder| {
        responder.respondsToSelector(objc2::sel!(hasMarkedText)) && {
            // SAFETY: the responder answers `hasMarkedText` (NSTextInputClient).
            let marked: bool = unsafe { objc2::msg_send![&*responder, hasMarkedText] };
            marked
        }
    })
}

/// AppKit's *local* monitor precedes WKWebView dispatch. It neither listens
/// outside this process nor needs Input Monitoring / Accessibility access.
struct LeaderMonitor(objc2::rc::Retained<objc2::runtime::AnyObject>);

impl LeaderMonitor {
    fn install(webview: &wry::WebView, leader: super::PaneLeaderSlot) -> Option<Self> {
        use objc2_app_kit::{NSEvent, NSEventMask, NSEventModifierFlags as Flags};
        use wry::WebViewExtMacOS as _;
        let mtm = objc2::MainThreadMarker::new()?;
        let view = webview.webview();
        let block = block2::RcBlock::new(move |ptr: NonNull<NSEvent>| {
            // SAFETY: AppKit lends the event for this synchronous callback.
            let event = unsafe { ptr.as_ref() };
            // The binding as it is now; the borrow ends before any callback.
            let leader = leader.borrow().clone();
            if let Some(leader) = leader
                && let Some(window) = view.window()
                && window.isKeyWindow()
                && event
                    .window(mtm)
                    .as_deref()
                    .is_some_and(|w| std::ptr::eq(w, &*window))
                && !view.isHiddenOrHasHiddenAncestor()
                && page_is_responder(&view, &window)
                && leader.prefix.borrow().is_some()
            {
                let flags = event.modifierFlags();
                let modifiers = gpui_kit::Modifiers {
                    control: flags.contains(Flags::Control),
                    alt: flags.contains(Flags::Option),
                    shift: flags.contains(Flags::Shift),
                    platform: flags.contains(Flags::Command),
                    function: flags.contains(Flags::Function),
                };
                if let Some(chars) = event.charactersIgnoringModifiers()
                    && leader.pressed(
                        modifiers,
                        &chars.to_string(),
                        event.isARepeat(),
                        composing(&window),
                    )
                {
                    return std::ptr::null_mut();
                }
            }
            ptr.as_ptr()
        });
        unsafe {
            NSEvent::addLocalMonitorForEventsMatchingMask_handler(NSEventMask::KeyDown, &block)
        }
        .map(Self)
    }
}

impl Drop for LeaderMonitor {
    fn drop(&mut self) {
        unsafe { objc2_app_kit::NSEvent::removeMonitor(&self.0) };
    }
}

impl Drop for NativeView {
    fn drop(&mut self) {
        use wry::WebViewExtMacOS as _;
        let hosted = self.hosted.take();
        let page = self.webview.webview();
        if full_screen_state(&*page) != 0 {
            // The page leaves full screen first, and goes once WebKit is
            // done (dropped while WebKit is still leaving, the app aborts
            // inside WebKit). Its frame waits with it, hidden since nothing
            // draws it, so WebKit's placeholder keeps its place until then
            // and goes with the frame.
            leave_full_screen(&*page);
            let webview = self.webview.clone();
            after_full_screen(page, move || {
                drop(hosted);
                drop(webview);
            });
        }
    }
}

/// `WKFullscreenState`: 0 while the page is in the app's window, anything
/// else while WebKit has it. Always 0 before macOS 13, which can't tell.
fn full_screen_state<T: objc2::Message>(page: &T) -> isize {
    use objc2::{msg_send, sel};
    // SAFETY: `page` is a live WKWebView, asked on the main thread.
    unsafe {
        let known: bool = msg_send![page, respondsToSelector: sel!(fullscreenState)];
        if known {
            msg_send![page, fullscreenState]
        } else {
            0
        }
    }
}

/// Ask WebKit to take `page` out of full screen (its picture in picture
/// closes too). The placeholder goes; the page ends up in no window.
fn leave_full_screen<T: objc2::Message>(page: &T) {
    // SAFETY: `page` is a live WKWebView (macOS 13 or later, as it is in
    // full screen); the completion handler may be nil.
    unsafe {
        let _: () = objc2::msg_send![
            page,
            closeAllMediaPresentationsWithCompletionHandler: None::<&block2::Block<dyn Fn()>>
        ];
    }
}

/// Run `then` once WebKit is done taking `page` out of full screen: asked
/// ten times a second, for as long as that takes.
fn after_full_screen<T: objc2::Message + 'static>(
    page: objc2::rc::Retained<T>,
    then: impl FnOnce() + 'static,
) {
    use objc2::runtime::AnyObject;
    use objc2::{class, msg_send};
    let then = std::cell::RefCell::new(Some(then));
    let check = block2::RcBlock::new(move |timer: *mut AnyObject| {
        if full_screen_state(&*page) != 0 {
            return;
        }
        // SAFETY: the timer that is calling this block.
        unsafe {
            let _: () = msg_send![&*timer, invalidate];
        }
        if let Some(then) = then.borrow_mut().take() {
            then();
        }
    });
    // SAFETY: the main run loop keeps the timer, and the timer the block,
    // until it is invalidated.
    unsafe {
        let _: *mut AnyObject = msg_send![
            class!(NSTimer),
            scheduledTimerWithTimeInterval: 0.1f64,
            repeats: true,
            block: &*check
        ];
    }
}

/// A click in a page moves GPUI's focus to the page. This is where the
/// focus of the app's own was in each window, to go back there.
#[derive(Default)]
struct Keyboard {
    pages: Vec<WeakFocusHandle>,
    app: HashMap<WindowId, WeakFocusHandle>,
}

impl Global for Keyboard {}

impl Keyboard {
    fn is_page(focus: &FocusHandle, cx: &App) -> bool {
        cx.try_global::<Self>()
            .is_some_and(|keyboard| keyboard.pages.iter().any(|page| page == focus))
    }
}

/// Tell `page`'s focus from the app's own.
pub(super) fn know_page(page: &gpui_kit::NativeView, cx: &mut App) {
    let focus = page.focus_handle(cx).downgrade();
    let pages = &mut cx.default_global::<Keyboard>().pages;
    pages.retain(|page| page.upgrade().is_some());
    pages.push(focus);
}

/// Remember what of the app's own has the focus. Called as a page is drawn:
/// moving the focus draws the window, so that is before a click in the page.
pub(super) fn remember_app_focus(window: &Window, cx: &mut App) {
    if let Some(focus) = window.focused(cx).filter(|f| !Keyboard::is_page(f, cx)) {
        let id = Window::window_handle(window).window_id();
        cx.default_global::<Keyboard>()
            .app
            .insert(id, focus.downgrade());
    }
}

/// If a page has the keyboard, the app gets it back, where it was.
pub(super) fn reclaim_keyboard(window: &mut Window, cx: &mut App) {
    if !window
        .focused(cx)
        .is_some_and(|focus| Keyboard::is_page(&focus, cx))
    {
        return;
    }
    let id = Window::window_handle(window).window_id();
    let app = cx
        .try_global::<Keyboard>()
        .and_then(|keyboard| keyboard.app.get(&id)?.upgrade());
    match app {
        Some(focus) => window.focus(&focus, cx),
        None => window.blur(cx),
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::rc::Rc;

    use objc2::rc::Retained;
    use objc2::runtime::{AnyObject, NSObject};
    use objc2::{AllocAnyThread as _, DefinedClass as _, class, define_class, msg_send};

    use super::after_full_screen;

    define_class!(
        /// Stands for a web view: answers `fullscreenState` with what the
        /// test sets.
        #[unsafe(super(NSObject))]
        #[ivars = Cell<isize>]
        struct Page;

        impl Page {
            #[unsafe(method(fullscreenState))]
            fn full_screen_state(&self) -> isize {
                self.ivars().get()
            }
        }
    );

    /// Let this thread's run loop (and the timers on it) run for a while.
    fn run_for(seconds: f64) {
        // SAFETY: plain Foundation calls on the calling thread's run loop.
        unsafe {
            let run_loop: Retained<AnyObject> = msg_send![class!(NSRunLoop), currentRunLoop];
            let until: Retained<AnyObject> =
                msg_send![class!(NSDate), dateWithTimeIntervalSinceNow: seconds];
            let _: () = msg_send![&*run_loop, runUntilDate: &*until];
        }
    }

    /// A page dropped in full screen is kept while WebKit has it, however
    /// long that takes (past fifty checks, where it used to be given up),
    /// and goes once, when WebKit is done: dropped sooner, the app aborts
    /// inside WebKit.
    #[test]
    fn a_page_goes_only_once_webkit_is_done_with_it() {
        const EXITING: isize = 3;
        let page: Retained<Page> = {
            let page = Page::alloc().set_ivars(Cell::new(EXITING));
            // SAFETY: NSObject's plain initializer.
            unsafe { msg_send![super(page), init] }
        };
        let gone = Rc::new(Cell::new(0));
        let count = gone.clone();
        after_full_screen(page.clone(), move || count.set(count.get() + 1));

        run_for(5.3);
        assert_eq!(gone.get(), 0, "WebKit still has the page");

        page.ivars().set(0);
        run_for(0.3);
        assert_eq!(gone.get(), 1, "WebKit is done: the page goes");

        run_for(0.3);
        assert_eq!(gone.get(), 1, "and only once");
    }
}
