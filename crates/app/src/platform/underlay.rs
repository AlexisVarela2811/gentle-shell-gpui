//! A layer of the system's own under everything GPUI draws in a window, for
//! a backdrop another device draws: its frames go to the screen without
//! GPUI drawing the window again. macOS only; elsewhere [`Underlay::new`]
//! finds none and the backdrop goes through GPUI as an image.

#[cfg(target_os = "macos")]
pub use macos::{Layer, Underlay};
#[cfg(not(target_os = "macos"))]
pub use other::{Layer, Underlay};

#[cfg(target_os = "macos")]
mod macos {
    use gpui_kit::Window;
    use objc2::rc::Retained;
    use objc2::{MainThreadMarker, MainThreadOnly as _};
    use objc2_app_kit::{NSAutoresizingMaskOptions, NSView, NSWindowOrderingMode};
    use objc2_quartz_core::{CAMetalLayer, kCAGravityResize};
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};

    /// The view that holds the layer, between the window's blur of the
    /// desktop and GPUI's view (which is see-through where nothing opaque
    /// is painted). It leaves the window when dropped.
    pub struct Underlay {
        view: Retained<NSView>,
        layer: Layer,
    }

    /// The layer, for the thread that draws into it.
    #[derive(Clone)]
    pub struct Layer(Retained<CAMetalLayer>);

    // SAFETY: a `CAMetalLayer` hands out and presents drawables from any
    // thread; the main thread only sets it up before it is shared.
    unsafe impl Send for Layer {}

    impl Underlay {
        /// Put one under `window`'s contents, and under the one there is
        /// already (`over`), filling it at any size.
        pub fn new(window: &Window, over: Option<&Self>) -> Option<Self> {
            let main = MainThreadMarker::new()?;
            // GPUI's own `Window::window_handle` shadows the trait's.
            let Ok(RawWindowHandle::AppKit(handle)) =
                HasWindowHandle::window_handle(window).map(|handle| handle.as_raw())
            else {
                return None;
            };
            // SAFETY: GPUI's view lives as long as its window, which this
            // borrows.
            let gpui: &NSView = unsafe { handle.ns_view.cast().as_ref() };
            // SAFETY: asked on the main thread; the superview is retained.
            let content = unsafe { gpui.superview() }?;
            let layer = CAMetalLayer::new();
            // SAFETY: a constant of QuartzCore.
            layer.setContentsGravity(unsafe { kCAGravityResize });
            let view = NSView::initWithFrame(NSView::alloc(main), content.bounds());
            view.setAutoresizingMask(
                NSAutoresizingMaskOptions::ViewWidthSizable
                    | NSAutoresizingMaskOptions::ViewHeightSizable,
            );
            // The layer first: the view then hosts it instead of making its own.
            view.setLayer(Some(&layer));
            view.setWantsLayer(true);
            // GPUI keeps the web pages it draws over in containers right under
            // its view: a backdrop goes under them too.
            let views = content.subviews();
            let rearmost_page = views
                .iter()
                .find(|view| view.class().name() == c"GPUINativeViewContainer");
            let front = match over {
                Some(over) => &over.view,
                None => rearmost_page.as_deref().unwrap_or(gpui),
            };
            content.addSubview_positioned_relativeTo(
                &view,
                NSWindowOrderingMode::Below,
                Some(front),
            );
            Some(Self {
                view,
                layer: Layer(layer),
            })
        }

        pub fn layer(&self) -> Layer {
            self.layer.clone()
        }
    }

    impl Drop for Underlay {
        fn drop(&mut self) {
            self.view.removeFromSuperview();
        }
    }

    impl Layer {
        /// The layer as something `instance`'s devices draw into. Keep the
        /// layer as long as it.
        pub fn surface(&self, instance: &wgpu::Instance) -> Result<wgpu::Surface<'static>, String> {
            let layer = Retained::as_ptr(&self.0).cast_mut().cast();
            // SAFETY: a live `CAMetalLayer`, which wgpu retains.
            unsafe {
                instance.create_surface_unsafe(wgpu::SurfaceTargetUnsafe::CoreAnimationLayer(layer))
            }
            .map_err(|e| e.to_string())
        }
    }
}

#[cfg(not(target_os = "macos"))]
mod other {
    use gpui_kit::Window;

    pub struct Underlay {
        layer: Layer,
    }

    #[derive(Clone)]
    pub enum Layer {}

    impl Underlay {
        pub fn new(_: &Window, _: Option<&Self>) -> Option<Self> {
            None
        }

        pub fn layer(&self) -> Layer {
            self.layer.clone()
        }
    }

    impl Layer {
        pub fn surface(&self, _: &wgpu::Instance) -> Result<wgpu::Surface<'static>, String> {
            match *self {}
        }
    }
}
