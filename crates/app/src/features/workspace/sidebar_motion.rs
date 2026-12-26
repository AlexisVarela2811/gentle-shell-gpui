//! Sidebar visibility transitions never interpolate the persisted resize width.

use super::*;
use gentle_core::workspaces::{SidebarSlide, shown_sidebar_width};
use std::time::Instant;

#[derive(Default)]
pub(super) struct SidebarMotion {
    slide: Option<(Instant, SidebarSlide)>,
    pub(super) revision: u64,
    pub(super) requested_at: Option<Instant>,
    pub(super) suspended: bool,
    /// The request the panel was last docked for, or that was closed over
    /// the panes: with no room to dock it, only a later one floats.
    pub(super) settled_at: Option<Instant>,
    /// Turned on, and not docked since: closing it turns it off again.
    pub(super) turned_on: bool,
    pub(super) active_drag: std::rc::Weak<std::cell::Cell<u64>>,
}

impl SidebarMotion {
    pub(super) fn retarget(&mut self, was_open: bool, reduce_motion: bool) {
        self.revision += 1;
        let now = Instant::now();
        let from = self.fraction(was_open, now);
        self.slide = (!reduce_motion).then(|| (now, SidebarSlide::new(from, !was_open)));
    }

    /// Asked for since it was last docked or closed.
    pub(super) fn asked(&self) -> bool {
        self.requested_at != self.settled_at
    }

    fn allocation(&self, width: f32, fraction: f32) -> f32 {
        width * fraction
    }

    fn fraction(&self, open: bool, now: Instant) -> f32 {
        self.slide
            .map_or(if open { 1. } else { 0. }, |(at, slide)| {
                slide.fraction(now.duration_since(at).as_secs_f32())
            })
    }

    pub(super) fn advance(&mut self, now: Instant, reduce_motion: bool) -> bool {
        if reduce_motion
            || self.slide.is_some_and(|(at, _)| {
                now.duration_since(at).as_secs_f32() >= SidebarSlide::SECONDS
            })
        {
            self.slide = None;
        }
        self.slide.is_some()
    }
}

impl Workspace {
    /// The effective row geometry is computed once from all dock reservations.
    pub(super) fn responsive_geometry(
        &self,
        window: f32,
        scale: f32,
        now: Instant,
        cx: &App,
    ) -> responsive::Allocation {
        self.responsive_plan(window, scale, now, cx).layout
    }

    pub(super) fn responsive_plan(
        &self,
        window: f32,
        scale: f32,
        now: Instant,
        cx: &App,
    ) -> responsive::Coexistence {
        let profile = self.layout_profiles.current();
        let rails = usize::from(profile.has(ToolPlacement::Left))
            + usize::from(profile.has(ToolPlacement::Right));
        let devices = self.devices.read(cx);
        // What the Command center hides takes no room from it.
        let device_request = if !self.home_hides_devices(cx)
            && devices.visible()
            && devices.preferred_mode() == crate::shared::floating::Mode::Docked
        {
            let width = crate::features::devices::DOCK_WIDTH / scale;
            responsive::DockRequest {
                width,
                minimum: width,
                requested_at: Some(devices.requested_at()),
            }
        } else {
            responsive::DockRequest::default()
        };
        responsive::coexist(
            window,
            rails,
            self.visible_sidebar_geometry(Side::Tabs, window, now),
            if self.home_hides(self.files_sidebar_motion.requested_at) {
                (0., 0.)
            } else {
                self.visible_sidebar_geometry(Side::Files, window, now)
            },
            self.sidebar_compact,
            responsive::DockRequests {
                right_at: self.files_sidebar_motion.requested_at,
                right_floats: self.files_sidebar_motion.asked(),
                manual_float_at: self.latest_manual_float(cx),
                browser: if self.home.is_some() {
                    responsive::DockRequest::default()
                } else {
                    self.browser_dock_request(window * scale, scale, cx)
                },
                devices: device_request,
            },
        )
    }

    /// The visible panel and inner gap, shared by layout and painting.
    pub(super) fn visible_sidebar_geometry(
        &self,
        side: Side,
        window: f32,
        now: Instant,
    ) -> (f32, f32) {
        let (width, fraction) = self.sidebar_geometry(side, window, now);
        (
            self.sidebar_allocation(side, width, fraction, now),
            6. * fraction,
        )
    }

    pub(super) fn sidebar_allocation(
        &self,
        side: Side,
        width: f32,
        fraction: f32,
        _now: Instant,
    ) -> f32 {
        match side {
            Side::Tabs => &self.tabs_sidebar_motion,
            Side::Files => &self.files_sidebar_motion,
        }
        .allocation(width, fraction)
    }

    pub(super) fn sidebar_motion_mut(&mut self, side: Side) -> &mut SidebarMotion {
        match side {
            Side::Tabs => &mut self.tabs_sidebar_motion,
            Side::Files => &mut self.files_sidebar_motion,
        }
    }

    pub(super) fn sidebar_drag_active(&self, side: Side, cx: &App) -> bool {
        let motion = match side {
            Side::Tabs => &self.tabs_sidebar_motion,
            Side::Files => &self.files_sidebar_motion,
        };
        cx.has_active_drag()
            && motion
                .active_drag
                .upgrade()
                .is_some_and(|revision| revision.get() == motion.revision)
    }

    /// The full content width and the fraction allocated to it in the row.
    pub(super) fn sidebar_geometry(&self, side: Side, window: f32, now: Instant) -> (f32, f32) {
        let (saved, open, motion) = match side {
            Side::Tabs => (
                self.tabs_sidebar_width,
                self.navigation_visible(),
                &self.tabs_sidebar_motion,
            ),
            Side::Files => (
                self.files_sidebar_width,
                self.sidebar_visible,
                &self.files_sidebar_motion,
            ),
        };
        let fraction = if matches!(side, Side::Files) && self.right_sidebar_view().is_none() {
            0.
        } else {
            motion.fraction(open, now)
        };
        let width = if matches!(side, Side::Tabs) && self.sidebar_compact {
            COMPACT_SIDEBAR_WIDTH
        } else {
            shown_sidebar_width(saved, window)
        };
        (width, fraction)
    }
}
