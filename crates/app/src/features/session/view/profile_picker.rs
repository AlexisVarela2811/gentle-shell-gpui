//! The composer's profile chip: the profile the session uses, and the quick
//! switch it opens ([`ProfileSwitch`]), which the Command center opens too.

use std::rc::Rc;

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::popover::Popover;
use gpui_kit::component::{Icon, Selectable, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::features::profiles::{CloseSwitch, ProfileSwitch};
use crate::features::session::SessionView;
use crate::features::session::state::desktop::config::RoutedProfile;
use crate::shared::language;
use crate::shared::ui;

struct Kept(Entity<ProfileSwitch>);

/// What the button of a session's profile says.
pub(crate) struct ProfileWords {
    /// The profile's name, or that there is none.
    pub(crate) name: String,
    pub(crate) tip: String,
    /// Nobody chose it for this session.
    inherited: bool,
}

impl SessionView {
    /// The profile this session uses, chosen for it or inherited.
    pub(crate) fn profile_in_use(&self) -> Option<&str> {
        match self.desktop.routed_profile()? {
            RoutedProfile::Chosen(name) | RoutedProfile::Inherited(name) => Some(name),
            RoutedProfile::Unset => None,
        }
    }

    fn open_profile_picker(&mut self, cx: &mut Context<Self>) {
        self.live.model_picker = false;
        self.live.effort_picker = false;
        self.usage.context_details_open = false;
        self.usage.session_details_expanded = false;
        self.live.profile_picker = true;
        cx.notify();
    }

    /// Close the quick switch; `refocus` gives the keyboard back to the
    /// composer (not when something else already took it).
    fn close_profile_picker(&mut self, refocus: bool, window: &mut Window, cx: &mut Context<Self>) {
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
    /// are none.
    pub(crate) fn profile_words(&self, cx: &App) -> Option<ProfileWords> {
        // Another agent has none.
        if self.agent.is_some() {
            return None;
        }
        let (name, tip, inherited) = match self.desktop.routed_profile()? {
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
        Some(ProfileWords {
            name,
            tip,
            inherited,
        })
    }

    /// A `narrow` pane keeps the icon, and the tooltip the rest.
    pub(super) fn render_profile_picker(
        &self,
        narrow: bool,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement> {
        let ProfileWords {
            name: label,
            tip,
            inherited,
        } = self.profile_words(cx)?;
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
        let session = cx.entity().downgrade();
        let (opens, closes) = (session.clone(), session.clone());
        let open = move |_: &mut Window, cx: &mut App| {
            let _ = opens.update(cx, |this, cx| this.open_profile_picker(cx));
        };
        let close = move |refocus: bool, window: &mut Window, cx: &mut App| {
            let _ = closes.update(cx, |this, cx| {
                this.close_profile_picker(refocus, window, cx)
            });
        };
        let shows = self.live.profile_picker;
        Some(
            self.profile_popover(session, trigger, shows, open, Rc::new(close), cx)
                .anchor(Anchor::BottomLeft),
        )
    }

    /// The quick switch of this session, `session`, under `trigger`, for the
    /// screen that keeps whether it `shows`, and is told to `open` and to
    /// `close` it.
    pub(crate) fn profile_popover(
        &self,
        session: WeakEntity<Self>,
        trigger: impl Selectable + IntoElement + 'static,
        shows: bool,
        open: impl Fn(&mut Window, &mut App) + 'static,
        close: CloseSwitch,
        cx: &App,
    ) -> Popover {
        let search = self.profile_search.clone();
        let (cleared, closed) = (search.clone(), close.clone());
        Popover::new("profile-picker")
            .trigger(trigger)
            .open(shows)
            .track_focus(&search.focus_handle(cx))
            .on_open_change(move |opens, window, cx| {
                if !opens {
                    return closed(true, window, cx);
                }
                open(window, cx);
                cleared.update(cx, |state, cx| {
                    state.set_value("", window, cx);
                    state.focus(window, cx);
                });
            })
            .w(rems(380. / 16.))
            .appearance(false)
            .content(move |_, window, cx| {
                // Kept by the window while it draws, not by the screen: it
                // holds the tab. In a cell of its own, since the window
                // redraws the screen when a keyed state notifies, the switch
                // follows the tab, and the two would never settle.
                let (session, search, close) = (session.clone(), search.clone(), close.clone());
                let kept = window.use_keyed_state("profile-switch", cx, |window, cx| {
                    Kept(cx.new(|cx| ProfileSwitch::new(session, search, close, window, cx)))
                });
                let switch = kept.read(cx).0.clone();
                ui::popover_in("profile-switch-in", div().w_full().child(switch))
            })
    }
}
