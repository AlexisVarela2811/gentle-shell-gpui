//! Pasting what a page of the in-app browser copied, on Linux.
//!
//! A page's copy belongs to GTK, which answers for it only while the app's
//! main thread runs GTK's loop (`browser/linux.rs`, `pump`). GPUI reads the
//! clipboard on that same thread and waits for the owner's answer, format by
//! format, so it waited for itself: over a minute per read. Every paste (text
//! fields, terminals, canvases) reads through GPUI's [`Platform`], so the
//! app's hands over what GTK holds in this process without asking X, and
//! leaves everything else to GPUI's own.

use std::cell::RefCell;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use futures_channel::oneshot;
use gpui_kit::*;
use gtk::gdk;
use smallvec::SmallVec;

/// The app on GPUI's platform for this system, reading a page's copy from GTK.
pub fn application() -> Application {
    Application::with_platform(Rc::new(PagePlatform(platform::current_platform(false))))
}

/// What a page copied: the clipboard while GTK owns it in this process (`None`
/// inside when that is neither an image nor text). `None` when anyone else
/// does, GPUI included. The answers come from GTK's own callbacks before each
/// request returns, so its loop never runs here, in the middle of an update.
fn page_copy() -> Option<Option<ClipboardItem>> {
    if !gtk::is_initialized_main_thread() {
        return None;
    }
    // Another program's window can be known to GDK too, as a foreign one.
    gdk::selection_owner_get(&gdk::SELECTION_CLIPBOARD)
        .filter(|owner| owner.window_type() != gdk::WindowType::Foreign)?;
    let clipboard = gtk::Clipboard::get(&gdk::SELECTION_CLIPBOARD);
    // An image first, as GPUI reads other programs' copies. GTK offers every
    // picture as PNG too.
    let png = answer(|done| {
        clipboard.request_contents(&gdk::Atom::intern("image/png"), move |_, contents| {
            done(contents.data())
        })
    });
    if let Some(png) = png.filter(|png| !png.is_empty()) {
        let image = Image::from_bytes(ImageFormat::Png, png);
        return Some(Some(ClipboardItem::new_image(&image)));
    }
    let text = answer(|done| clipboard.request_text(move |_, text| done(text.map(str::to_owned))));
    Some(text.flatten().map(ClipboardItem::new_string))
}

/// What `request`'s callback was given, if it was called before returning.
fn answer<T: 'static>(request: impl FnOnce(Box<dyn FnOnce(T)>)) -> Option<T> {
    let answer = Rc::new(RefCell::new(None));
    request(Box::new({
        let answer = answer.clone();
        move |value| *answer.borrow_mut() = Some(value)
    }));
    answer.take()
}

/// GPUI's platform, but for reading the clipboard.
struct PagePlatform(Rc<dyn Platform>);

/// Methods that only pass the call on.
macro_rules! forward {
    ($(fn $name:ident(&self $(, $arg:ident: $ty:ty)*) $(-> $ret:ty)?;)*) => {
        $(fn $name(&self $(, $arg: $ty)*) $(-> $ret)? {
            self.0.$name($($arg),*)
        })*
    };
}

// A method left to the trait's default would silently drop what GPUI's
// platform does for it.
#[deny(clippy::missing_trait_methods)]
impl Platform for PagePlatform {
    fn read_from_clipboard(&self) -> Option<ClipboardItem> {
        page_copy().unwrap_or_else(|| self.0.read_from_clipboard())
    }

    fn read_from_clipboard_async(&self) -> Task<Result<Option<ClipboardItem>, ClipboardReadError>> {
        match page_copy() {
            Some(copy) => Task::ready(Ok(copy)),
            None => self.0.read_from_clipboard_async(),
        }
    }

    forward! {
        fn write_to_clipboard(&self, item: ClipboardItem);
        fn read_from_primary(&self) -> Option<ClipboardItem>;
        fn write_to_primary(&self, item: ClipboardItem);

        fn platform_info(&self) -> PlatformInfo;
        fn background_executor(&self) -> BackgroundExecutor;
        fn foreground_executor(&self) -> ForegroundExecutor;
        fn text_system(&self) -> Arc<dyn PlatformTextSystem>;
        fn run(&self, on_finish_launching: Box<dyn 'static + FnOnce()>);
        fn quit(&self);
        fn set_initial_windowing(&self, request: WindowingRequest);
        fn request_windowing(&self, request: WindowingRequest) -> Task<Result<()>>;
        fn restart(&self, binary_path: Option<PathBuf>, arguments: Vec<OsString>);
        fn activate(&self, ignoring_other_apps: bool);
        fn set_activation_policy(&self, policy: ActivationPolicy);
        fn hide(&self);
        fn hide_other_apps(&self);
        fn unhide_other_apps(&self);

        fn displays(&self) -> Vec<Rc<dyn PlatformDisplay>>;
        fn primary_display(&self) -> Option<Rc<dyn PlatformDisplay>>;
        fn on_displays_changed(&self, callback: Box<dyn FnMut()>);
        fn active_window(&self) -> Option<AnyWindowHandle>;
        fn window_stack(&self) -> Option<Vec<AnyWindowHandle>>;
        fn is_screen_capture_supported(&self) -> bool;
        fn screen_capture_sources(&self) -> oneshot::Receiver<Result<Vec<Rc<dyn ScreenCaptureSource>>>>;
        fn open_window(&self, handle: AnyWindowHandle, options: WindowParams) -> Result<Box<dyn PlatformWindow>>;
        fn window_appearance(&self) -> WindowAppearance;
        fn set_window_appearance(&self, appearance: Option<WindowAppearance>);
        fn button_layout(&self) -> Option<WindowButtonLayout>;
        fn text_scale_factor(&self) -> f32;
        fn on_text_scale_factor_change(&self, callback: Box<dyn FnMut()>);

        fn open_url(&self, url: &str);
        fn on_open_urls(&self, callback: Box<dyn FnMut(Vec<String>)>);
        fn register_url_scheme(&self, url: &str) -> Task<Result<()>>;
        fn prompt_for_paths(&self, options: PathPromptOptions) -> oneshot::Receiver<Result<Option<Vec<PathBuf>>>>;
        fn prompt_for_new_path(&self, directory: &Path, suggested_name: Option<&str>) -> oneshot::Receiver<Result<Option<PathBuf>>>;
        fn can_select_mixed_files_and_dirs(&self) -> bool;
        fn reveal_path(&self, path: &Path);
        fn open_with_system(&self, path: &Path);

        fn on_quit(&self, callback: Box<dyn FnMut() -> bool>);
        fn on_reopen(&self, callback: Box<dyn FnMut()>);
        fn on_system_sleep(&self, callback: Box<dyn FnMut()>);
        fn on_system_wake(&self, callback: Box<dyn FnMut()>);
        fn on_app_lifecycle(&self, callback: Box<dyn FnMut(AppLifecyclePhase)>);
        fn on_memory_warning(&self, callback: Box<dyn FnMut()>);
        fn gestures(&self) -> Option<Rc<dyn PlatformGestures>>;

        fn set_menus(&self, menus: Vec<Menu>, keymap: &Keymap);
        fn get_menus(&self) -> Option<Vec<OwnedMenu>>;
        fn set_dock_menu(&self, menu: Vec<MenuItem>, keymap: &Keymap);
        fn perform_dock_menu_action(&self, action: usize);
        fn add_recent_document(&self, path: &Path);
        fn update_jump_list(&self, menus: Vec<MenuItem>, entries: Vec<SmallVec<[PathBuf; 2]>>) -> Task<Vec<SmallVec<[PathBuf; 2]>>>;
        fn on_app_menu_action(&self, callback: Box<dyn FnMut(&dyn Action)>);
        fn on_will_open_app_menu(&self, callback: Box<dyn FnMut()>);
        fn on_validate_app_menu_command(&self, callback: Box<dyn FnMut(&dyn Action) -> bool>);

        fn debug_state(&self) -> serde_json::Value;
        fn thermal_state(&self) -> ThermalState;
        fn on_thermal_state_change(&self, callback: Box<dyn FnMut()>);
        fn prevent_idle_sleep(&self, reason: &str) -> Task<Result<ActivityGuard>>;
        fn power_mode(&self) -> PowerMode;
        fn on_power_mode_change(&self, callback: Box<dyn FnMut()>);

        fn set_app_identity(&self, identifier: &str, name: &str);
        fn show_system_notification(&self, notification: SystemNotification);
        fn dismiss_system_notification(&self, tag: &str) -> Task<()>;
        fn on_system_notification_response(&self, callback: Box<dyn FnMut(SystemNotificationResponse)>);
        fn compositor_name(&self) -> &'static str;
        fn graphical_environment(&self) -> Option<GraphicalEnvironment>;
        fn app_path(&self) -> Result<PathBuf>;
        fn path_for_auxiliary_executable(&self, name: &str) -> Result<PathBuf>;

        fn set_cursor_style(&self, style: CursorStyle);
        fn hide_cursor_until_mouse_moves(&self);
        fn is_cursor_visible(&self) -> bool;
        fn should_auto_hide_scrollbars(&self) -> bool;

        fn write_credentials(&self, url: &str, username: &str, password: &[u8]) -> Task<Result<()>>;
        fn read_credentials(&self, url: &str) -> Task<Result<Option<(String, Vec<u8>)>>>;
        fn delete_credentials(&self, url: &str) -> Task<Result<()>>;

        fn keyboard_layout(&self) -> Box<dyn PlatformKeyboardLayout>;
        fn keyboard_mapper(&self) -> Rc<dyn PlatformKeyboardMapper>;
        fn on_keyboard_layout_change(&self, callback: Box<dyn FnMut()>);
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    // By name: the Kit's own `test` would shadow Rust's.
    use gpui_kit::{App, ClipboardEntry, ClipboardItem};
    use gtk::gdk;

    fn read(cx: &App) -> Option<ClipboardItem> {
        let start = Instant::now();
        let item = cx.read_from_clipboard();
        let took = start.elapsed();
        assert!(took < Duration::from_secs(2), "the read took {took:?}");
        item
    }

    /// GTK's copy stands for a page's, and nobody runs GTK's loop, as while
    /// the app pastes. One test: GTK stays on the thread that started it.
    #[test]
    #[ignore = "replaces the X clipboard: run it on a display of its own, `xvfb-run cargo test -p gentle-shell-gpui page_clipboard -- --ignored`"]
    fn a_page_copy_is_read_without_gtks_loop() {
        super::application().run(|cx| {
            gdk::set_allowed_backends("x11");
            gtk::init().unwrap();
            let page = gtk::Clipboard::get(&gdk::SELECTION_CLIPBOARD);

            page.set_text("página ✓");
            assert_eq!(
                read(cx).and_then(|item| item.text()).as_deref(),
                Some("página ✓")
            );

            // A copy made in the app after the page's.
            cx.write_to_clipboard(ClipboardItem::new_string("app".into()));
            assert_eq!(
                read(cx).and_then(|item| item.text()).as_deref(),
                Some("app")
            );

            let picture =
                gtk::gdk_pixbuf::Pixbuf::new(gtk::gdk_pixbuf::Colorspace::Rgb, false, 8, 3, 2)
                    .unwrap();
            picture.fill(0xff0000ff);
            page.set_image(&picture);
            let item = read(cx).unwrap();
            let [ClipboardEntry::Image(image)] = item.entries() else {
                panic!("not an image: {item:?}");
            };
            let image = image::load_from_memory(&image.bytes).unwrap();
            assert_eq!((image.width(), image.height()), (3, 2));

            // Neither text nor an image: nothing to paste, and no wait.
            let own = gtk::TargetEntry::new("application/x-own", gtk::TargetFlags::empty(), 0);
            assert!(page.set_with_data(&[own], |_, _, _| {}));
            assert!(read(cx).is_none());

            // Once the loop runs: it forgets a quit from before.
            cx.spawn(async |cx| cx.update(|cx| cx.quit())).detach();
        });
    }
}
