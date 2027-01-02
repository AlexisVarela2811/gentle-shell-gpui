use std::sync::Arc;

use core_graphics::{
    base::{kCGImageAlphaLast, kCGRenderingIntentDefault},
    color_space::CGColorSpace,
    data_provider::CGDataProvider,
    display::CGDisplay,
    image::CGImage,
};
use objc2::{MainThreadMarker, MainThreadOnly as _, rc::Retained};
use objc2_app_kit::{
    NSBackingStoreType, NSColor, NSFloatingWindowLevel, NSWindow,
    NSWindowCollectionBehavior as Behavior, NSWindowStyleMask,
};
use objc2_foundation::{NSPoint, NSRect, NSSize};
use objc2_quartz_core::CALayer;

pub struct Surface {
    window: Retained<NSWindow>,
    layer: Retained<CALayer>,
}

impl Surface {
    pub fn new() -> Option<Self> {
        let main = MainThreadMarker::new()?;
        // A borderless window cannot become key. Retained, not close(), owns its release.
        let window = unsafe {
            let window = NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(main),
                NSRect::new(NSPoint::new(0., 0.), NSSize::new(1., 1.)),
                NSWindowStyleMask::Borderless,
                NSBackingStoreType::Buffered,
                false,
            );
            window.setReleasedWhenClosed(false);
            window
        };
        window.setIgnoresMouseEvents(true);
        window.setExcludedFromWindowsMenu(true);
        window.setOpaque(false);
        window.setHasShadow(false);
        window.setBackgroundColor(Some(&NSColor::clearColor()));
        window.setLevel(NSFloatingWindowLevel);
        window.setCollectionBehavior(
            Behavior::CanJoinAllSpaces
                | Behavior::FullScreenAuxiliary
                | Behavior::Stationary
                | Behavior::IgnoresCycle,
        );
        let view = window.contentView()?;
        // Install before wantsLayer so the view hosts our layer rather than redrawing it.
        let layer = CALayer::layer();
        view.setLayer(Some(&layer));
        view.setWantsLayer(true);
        Some(Self { window, layer })
    }

    pub fn show(&mut self, x: f64, y: f64, frame: &image::RgbaImage) {
        let (w, h) = frame.dimensions();
        if w == 0 || h == 0 {
            return;
        }
        let image = CGImage::new(
            w as usize,
            h as usize,
            8,
            32,
            w as usize * 4,
            &CGColorSpace::create_device_rgb(),
            kCGImageAlphaLast,
            &CGDataProvider::from_buffer(Arc::new(frame.as_raw().clone())),
            false,
            kCGRenderingIntentDefault,
        );
        // Quartz uses the primary display's top left, AppKit its bottom left.
        let origin = NSPoint::new(
            x - f64::from(w) / 2.,
            CGDisplay::main().bounds().size.height - y - f64::from(h) / 2.,
        );
        self.window
            .setFrame_display(NSRect::new(origin, NSSize::new(w.into(), h.into())), false);
        // CALayer accepts and retains a CGImageRef as its contents.
        unsafe {
            self.layer
                .setContents(Some(&*std::ptr::from_ref(&*image).cast()))
        };
        self.layer.removeAllAnimations();
        self.window.orderFrontRegardless();
    }
}

impl Drop for Surface {
    fn drop(&mut self) {
        self.window.close();
    }
}
