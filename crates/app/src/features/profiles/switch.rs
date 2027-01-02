//! The quick switch of the composer and of the Command center: find a profile
//! and use it in the session.
//! It is a [`ProfilesView`] that isn't drawn: the list it read, and its own
//! Use in this session. When that needs more than a list can ask (Gentle
//! Shell's confirmation, a sign-in, unsaved edits), that same screen opens
//! where it stopped.

use std::rc::Rc;

use gentle_core::list_nav;
use gentle_core::profiles::{LibraryRow, in_use, switch_rows};
use gpui_kit::assets::IconName;
use gpui_kit::base::FocusTrapElement as _;
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{Icon, Size, WindowExt as _, h_flex, v_flex};
use gpui_kit::*;

use super::{ProfilesEvent, ProfilesView, Tone, session_models};
use crate::features::session::{SessionEvent, SessionView};
use crate::shared::button::ActionButton;
use crate::shared::{language, ui};

impl ProfilesView {
    /// An `apply_profile` hasn't been answered yet.
    fn applying(&self) -> bool {
        self.asked.is_some() || self.remote().is_some_and(|remote| remote.applying())
    }

    /// Select `name` to apply it. Whether it can go as saved: with unsaved
    /// edits waiting for it, the screen has to show them first.
    fn choose_saved(&mut self, name: String) -> bool {
        self.set_aside();
        self.select(Some(name), false);
        self.status = None;
        self.change_count() == 0
    }
}

/// Tells the screen that shows the switch to close it; whether the keyboard
/// goes back to where it was (not when something else already took it).
pub(crate) type CloseSwitch = Rc<dyn Fn(bool, &mut Window, &mut App)>;

pub(crate) struct ProfileSwitch {
    session: WeakEntity<SessionView>,
    close: CloseSwitch,
    /// The tab's own search field, as its other pickers'.
    search: Entity<InputState>,
    /// The screen it works through, from the moment it opened: the profiles
    /// are read once, and again only when Gentle Shell says they changed.
    profiles: Option<Entity<ProfilesView>>,
    /// The highlighted profile, counting only the profiles listed.
    cursor: usize,
    scroll: ScrollHandle,
    /// A profile was picked and it isn't known yet how it went.
    applying: bool,
    focus: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

impl ProfileSwitch {
    pub(crate) fn new(
        session: WeakEntity<SessionView>,
        search: Entity<InputState>,
        close: CloseSwitch,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus = cx.focus_handle();
        let weak = cx.entity().downgrade();
        let subscriptions = vec![
            cx.subscribe(&search, |this, _, event: &InputEvent, cx| {
                if let InputEvent::Change = event {
                    this.cursor = 0;
                    this.scroll.scroll_to_item(0);
                    cx.notify();
                }
            }),
            // ↑/↓/Enter/Esc beat the focused search field.
            cx.intercept_keystrokes(move |event, window, cx| {
                let consumed = weak
                    .update(cx, |this, cx| this.key(&event.keystroke, window, cx))
                    .unwrap_or(false);
                if consumed {
                    cx.stop_propagation();
                }
            }),
            // Another screen or picker took the keyboard.
            cx.on_focus_out(&focus, window, |this, _, window, cx| {
                if window.is_window_active() {
                    this.close(false, window, cx);
                }
            }),
        ];
        // It is made while its screen draws; reading waits for that.
        cx.defer_in(window, Self::load);
        Self {
            session,
            close,
            search,
            profiles: None,
            cursor: 0,
            scroll: ScrollHandle::new(),
            applying: false,
            focus,
            _subscriptions: subscriptions,
        }
    }

    fn load(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(session) = self.session.upgrade() else {
            return;
        };
        let (cwd, models) = {
            let session = session.read(cx);
            (session.cwd().clone(), session_models(session))
        };
        let profiles = cx.new(|cx| ProfilesView::new(cwd, models, Some(session), window, cx));
        self._subscriptions.push(cx.subscribe_in(
            &profiles,
            window,
            |this, view, event, window, cx| {
                // An older Shell: the session switches its own model.
                if let ProfilesEvent::UseInSession {
                    profile,
                    model,
                    thinking,
                } = event
                {
                    let (profile, model, thinking) =
                        (profile.clone(), model.clone(), thinking.clone());
                    let _ = this.session.update(cx, |session, cx| {
                        session.use_profile(profile, model, thinking, cx)
                    });
                    // A missing sign-in is still to be said (`settle`).
                    if !view.read(cx).sign_in {
                        this.applying = false;
                        this.close(true, window, cx);
                    }
                }
            },
        ));
        self._subscriptions
            .push(cx.observe_in(&profiles, window, |this, _, window, cx| {
                this.settle(window, cx);
                cx.notify();
            }));
        self.profiles = Some(profiles);
        cx.notify();
    }

    /// The profile the session uses, its own or inherited.
    fn session_profile(&self, cx: &App) -> Option<String> {
        self.session
            .upgrade()?
            .read(cx)
            .profile_in_use()
            .map(str::to_string)
    }

    fn rows(&self, profiles: &ProfilesView, cx: &App) -> Vec<LibraryRow> {
        let (session, repo) = (self.session_profile(cx), profiles.pin_winner());
        let used = in_use(
            &profiles.file.profiles,
            session.as_deref(),
            profiles.file.active.as_deref(),
            repo.as_deref(),
        );
        switch_rows(
            &profiles.file.profiles,
            &self.search.read(cx).value(),
            &used,
        )
    }

    /// The profiles listed, in order: their row and name.
    fn listed(&self, cx: &App) -> Vec<(usize, String)> {
        let Some(profiles) = self.profiles.as_ref().map(|view| view.read(cx)) else {
            return Vec::new();
        };
        self.rows(profiles, cx)
            .into_iter()
            .enumerate()
            .filter_map(|(at, row)| match row {
                LibraryRow::Profile(ix) => Some((at, profiles.file.profiles[ix].0.clone())),
                _ => None,
            })
            .collect()
    }

    fn highlighted(&self, cx: &App) -> Option<String> {
        let mut listed = self.listed(cx);
        let at = self.cursor.min(listed.len().checked_sub(1)?);
        Some(listed.swap_remove(at).1)
    }

    fn key(&mut self, keystroke: &Keystroke, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if keystroke.modifiers.modified() || !self.focus.contains_focused(window, cx) {
            return false;
        }
        if keystroke.key == "escape" {
            self.close(true, window, cx);
            return true;
        }
        // Enter on a button is that button's.
        if !self.search.focus_handle(cx).is_focused(window) {
            return false;
        }
        match keystroke.key.as_str() {
            side @ ("up" | "down") => {
                let listed = self.listed(cx);
                if !listed.is_empty() {
                    let at = self.cursor.min(listed.len() - 1);
                    self.cursor = list_nav::cycle(at, listed.len(), side == "down");
                    self.scroll.scroll_to_item(listed[self.cursor].0);
                }
            }
            "enter" => {
                if let Some(name) = self.highlighted(cx) {
                    self.apply(name, window, cx);
                }
            }
            _ => return false,
        }
        cx.notify();
        true
    }

    /// The library's Use in this session, on `name`.
    fn apply(&mut self, name: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(profiles) = self.profiles.clone() else {
            return;
        };
        if profiles.read(cx).busy {
            return;
        }
        if !profiles.update(cx, |view, _| view.choose_saved(name.clone())) {
            return self.open_library(Some(name), window, cx);
        }
        if profiles.read(cx).applied_in_session() {
            return self.close(true, window, cx);
        }
        self.applying = true;
        profiles.update(cx, |view, cx| view.use_in_session(cx));
    }

    /// How the pick went, once it is known: done closes the list, a refusal
    /// stays in it, and what it can't ask opens the library.
    fn settle(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(profiles) = self.profiles.clone() else {
            return;
        };
        let view = profiles.read(cx);
        if !self.applying || view.applying() {
            return;
        }
        if view.confirm.is_some() || view.sign_in {
            let name = view.selected.clone();
            return self.open_library(name, window, cx);
        }
        let Some((message, tone)) = view.status.clone() else {
            return;
        };
        self.applying = false;
        if tone == Tone::Good {
            window.push_notification(Notification::success(message), cx);
            self.close(true, window, cx);
        }
    }

    /// Go on in the library: on `profile`, or on its list.
    fn open_library(
        &mut self,
        profile: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(profiles) = self.profiles.clone() else {
            return;
        };
        self.applying = false;
        if let Some(profile) = profile {
            profiles.update(cx, |view, cx| view.show_profile(profile, cx));
        }
        self.close(false, window, cx);
        let _ = self
            .session
            .update(cx, |_, cx| cx.emit(SessionEvent::ShowProfiles(profiles)));
    }

    fn close(&self, refocus: bool, window: &mut Window, cx: &mut Context<Self>) {
        (self.close)(refocus, window, cx);
    }

    fn render_list(&self, profiles: &ProfilesView, cx: &Context<Self>) -> AnyElement {
        let message = |text: String, color: Hsla| {
            div()
                .px_3()
                .py_4()
                .text_size(rems(12. / 16.))
                .text_color(color)
                .child(text)
        };
        if let Some(error) = &profiles.error {
            return message(error.clone(), ui::danger()).into_any_element();
        }
        let rows = self.rows(profiles, cx);
        if rows.is_empty() {
            return message(language::text(cx, "profiles.list.no_match"), ui::faint())
                .into_any_element();
        }
        let session = self.session_profile(cx);
        let count = rows
            .iter()
            .filter(|row| matches!(row, LibraryRow::Profile(_)))
            .count();
        let cursor = self.cursor.min(count.saturating_sub(1));
        let mut at = 0;
        let list = v_flex()
            .id("profile-switch-list")
            .role(Role::ListBox)
            .aria_label(language::text(cx, "profiles.list.title"))
            .max_h(rems(340. / 16.))
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .px(rems(6. / 16.))
            .children(rows.into_iter().map(|row| {
                match row {
                    LibraryRow::InUse => ProfilesView::render_heading(
                        language::text(cx, "profiles.list.in_use"),
                        None,
                    )
                    .into_any_element(),
                    LibraryRow::Group(group) => ProfilesView::render_heading(
                        ProfilesView::group_title(&group, cx),
                        Some(group.count),
                    )
                    .into_any_element(),
                    LibraryRow::Profile(ix) => {
                        at += 1;
                        let in_session = session.as_deref() == Some(&profiles.file.profiles[ix].0);
                        self.render_profile(profiles, ix, at - 1 == cursor, in_session, cx)
                    }
                }
            }));
        div()
            .relative()
            .child(list)
            .vertical_scrollbar(&self.scroll)
            .into_any_element()
    }

    fn render_profile(
        &self,
        profiles: &ProfilesView,
        ix: usize,
        highlighted: bool,
        in_session: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        let (name, config) = &profiles.file.profiles[ix];
        let mut marks = profiles.marks(name);
        marks.in_session = in_session;
        let tags = ProfilesView::tags(&marks, cx);
        let account = ProfilesView::account(&marks, cx);
        let spoken = std::iter::once(name.clone())
            .chain(tags.iter().map(|(tag, _)| tag.clone()))
            .chain(account.map(|(text, _)| text))
            .collect::<Vec<_>>()
            .join(", ");
        let content = h_flex()
            .flex_1()
            .min_w_0()
            .gap_2()
            .child(
                div()
                    .flex_1()
                    .min_w(rems(96. / 16.))
                    .truncate()
                    .text_size(rems(13. / 16.))
                    .text_color(if in_session { ui::accent() } else { ui::fg() })
                    .child(name.clone()),
            )
            .children(ProfilesView::render_detail(tags, config));
        let target = name.clone();
        ui::picker_row(
            ("profile-switch-row", ix),
            highlighted,
            in_session,
            None,
            content,
        )
        .aria_label(spoken)
        .on_click(cx.listener(move |this, _, window, cx| this.apply(target.clone(), window, cx)))
        .test_support()
        .into_any_element()
    }

    fn render_footer(&self, cx: &Context<Self>) -> impl IntoElement {
        let machine = self.profiles.as_ref().and_then(|view| {
            let view = view.read(cx);
            view.machine.as_ref()?;
            Some(
                language::text(cx, "profiles.header.on")
                    .replace("{machine}", &view.machine_label(cx)),
            )
        });
        let ready = self
            .profiles
            .as_ref()
            .is_some_and(|view| !view.read(cx).loading);
        let highlighted = self.highlighted(cx).filter(|_| ready);
        h_flex()
            .p(rems(6. / 16.))
            .gap_1()
            .child(ui::tab_stop(
                ActionButton::new("profile-switch-edit")
                    .ghost()
                    .small()
                    .icon(Icon::new(IconName::Pencil))
                    .label(language::text(cx, "profiles.switch.edit"))
                    .disabled(highlighted.is_none())
                    .debug_selector(|| "profile-switch-edit".into())
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_library(highlighted.clone(), window, cx)
                    })),
            ))
            .child(ui::tab_stop(
                ActionButton::new("profile-switch-all")
                    .ghost()
                    .small()
                    .icon(Icon::new(IconName::Route))
                    .label(language::text(cx, "profiles.list.all"))
                    .debug_selector(|| "profile-switch-all".into())
                    .on_click(
                        cx.listener(|this, _, window, cx| this.open_library(None, window, cx)),
                    ),
            ))
            .children(machine.map(|machine| {
                div()
                    .flex_1()
                    .min_w_0()
                    .px_2()
                    .truncate()
                    .text_right()
                    .text_xs()
                    .text_color(ui::muted())
                    .child(machine)
            }))
    }
}

impl Render for ProfileSwitch {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let profiles = self.profiles.clone();
        let list = match &profiles {
            Some(profiles) if !profiles.read(cx).loading => self.render_list(profiles.read(cx), cx),
            _ => h_flex()
                .px_3()
                .py_4()
                .gap_2()
                .text_size(rems(12. / 16.))
                .text_color(ui::muted())
                .child(ui::spinner(Size::XSmall, ui::muted()))
                .child(language::text(cx, "profiles.loading"))
                .into_any_element(),
        };
        let status = profiles
            .as_ref()
            .and_then(|view| view.read(cx).render_status())
            .map(|status| {
                div()
                    .debug_selector(|| "profile-switch-status".into())
                    .flex()
                    .px_3()
                    .pt_2()
                    .child(status)
            });
        let content = v_flex()
            .w_full()
            .debug_selector(|| "profile-switch".into())
            .child(ui::search_well(&self.search))
            .child(list)
            .children(status)
            .child(self.render_footer(cx))
            .focus_trap("profile-switch-focus", &self.focus);
        ui::island(cx).w_full().child(content)
    }
}
