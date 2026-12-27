//! The composer's profile chip: the profile the session uses, and the quick
//! switch it opens ([`ProfileSwitch`]).

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::popover::Popover;
use gpui_kit::component::{Icon, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::features::profiles::ProfileSwitch;
use crate::features::session::SessionView;
use crate::features::session::state::desktop::config::RoutedProfile;
use crate::shared::language;
use crate::shared::ui;

struct Kept(Entity<ProfileSwitch>);

impl SessionView {
    /// The profile this session uses, chosen for it or inherited.
    pub(crate) fn profile_in_use(&self) -> Option<&str> {
        match self.desktop.routed_profile()? {
            RoutedProfile::Chosen(name) | RoutedProfile::Inherited(name) => Some(name),
            RoutedProfile::Unset => None,
        }
    }

    pub(in crate::features::session) fn open_profile_picker(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.live.model_picker = false;
        self.live.effort_picker = false;
        self.usage.context_details_open = false;
        self.usage.session_details_expanded = false;
        self.live.profile_picker = true;
        self.profile_search.update(cx, |state, cx| {
            state.set_value("", window, cx);
            state.focus(window, cx);
        });
        cx.notify();
    }

    /// Close the quick switch; `refocus` gives the keyboard back to the
    /// composer (not when something else already took it).
    pub(crate) fn close_profile_picker(
        &mut self,
        refocus: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.live.profile_picker {
            return;
        }
        self.live.profile_picker = false;
        if refocus {
            self.focus_composer(window, cx);
            self.live.escape_closed = Some(std::time::Instant::now());
        }
        cx.notify();
    }

    /// `None` while Gentle Shell can't tell the session's profile, or there
    /// are none. A `narrow` pane keeps the icon, and the tooltip the rest.
    pub(super) fn render_profile_picker(
        &self,
        narrow: bool,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement> {
        let (label, tip, inherited) = match self.desktop.routed_profile()? {
            RoutedProfile::Chosen(name) => (
                name.to_string(),
                language::text(cx, "session.picker.profile.tip").replace("{profile}", name),
                false,
            ),
            RoutedProfile::Inherited(name) => (
                name.to_string(),
                language::text(cx, "session.picker.profile.inherited_tip")
                    .replace("{profile}", name),
                true,
            ),
            RoutedProfile::Unset => (
                language::text(cx, "session.picker.profile.none"),
                language::text(cx, "session.picker.profile.none_tip"),
                false,
            ),
        };
        let trigger = Button::new("profile")
            .ghost()
            .xsmall()
            .min_w_0()
            .text_color(ui::muted())
            .debug_selector(|| "profile-chip".into())
            .tooltip(tip)
            .child(Icon::new(IconName::Route).xsmall().flex_none())
            .when(!narrow, |button| {
                button
                    .child(
                        div()
                            .debug_selector(|| "profile-chip-name".into())
                            .min_w_0()
                            .truncate()
                            .child(label),
                    )
                    .when(inherited, |button| {
                        button.child(
                            div()
                                .debug_selector(|| "profile-chip-inherited".into())
                                .min_w_0()
                                .truncate()
                                .text_color(ui::faint())
                                .child(language::text(cx, "session.picker.profile.inherited")),
                        )
                    })
                    .dropdown_caret(true)
            });
        let (toggle, session) = (cx.entity().downgrade(), cx.entity().downgrade());
        let search = self.profile_search.clone();
        Some(
            Popover::new("profile-picker")
                .anchor(Anchor::BottomLeft)
                .trigger(trigger)
                .open(self.live.profile_picker)
                .track_focus(&self.profile_search.focus_handle(cx))
                .on_open_change(move |open, window, cx| {
                    let _ = toggle.update(cx, |this, cx| match open {
                        true => this.open_profile_picker(window, cx),
                        false => this.close_profile_picker(true, window, cx),
                    });
                })
                .w(rems(380. / 16.))
                .appearance(false)
                .content(move |_, window, cx| {
                    // Kept by the window while it draws, not by the tab: it
                    // holds the tab. In a cell of its own, since the window
                    // redraws the tab when a keyed state notifies, the switch
                    // follows the tab, and the two would never settle.
                    let (session, search) = (session.clone(), search.clone());
                    let kept = window.use_keyed_state("profile-switch", cx, |window, cx| {
                        Kept(cx.new(|cx| ProfileSwitch::new(session, search, window, cx)))
                    });
                    let switch = kept.read(cx).0.clone();
                    ui::popover_in("profile-switch-in", div().w_full().child(switch))
                }),
        )
    }
}
