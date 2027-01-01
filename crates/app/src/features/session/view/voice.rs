//! The composer's mic toggle and the install confirmation it opens on first
//! use. Native chats can use another session's voice; older Shells show
//! nothing here. The states are the machine's:
//! idle mic, listening mic, transcribing spinner, installing progress.

use std::rc::Rc;

use gpui_kit::assets::IconName;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::*;

use crate::features::session::{CONTEXT, SessionView, ToggleVoice};
use crate::shared::button::ActionButton;
use crate::shared::{language, ui};
use gentle_core::voice::VoicePhase;

/// The human's answer to the install confirmation: approve (`true`) or
/// decline.
type Answer = Rc<dyn Fn(bool, &mut Window, &mut App)>;

/// How a screen draws its buttons beyond their look: the Command center's are
/// reached with Tab. The flag is of its group's main one.
type Dress = fn(ActionButton, bool) -> ActionButton;

impl SessionView {
    /// The mic button beside send: a round button when idle, solid red with
    /// a halo that grows with the voice while the mic is open, a spinner in
    /// the same place while it opens or transcribes, installing progress.
    /// Nothing without the voice domain.
    pub(super) fn render_voice_button(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let weak = cx.entity().downgrade();
        let toggle = move |window: &mut Window, cx: &mut App| {
            let _ = weak.update(cx, |this, cx| {
                this.toggle_voice(cx);
                if this.borrowed.is_some() {
                    this.focus_composer(window, cx);
                }
            });
        };
        let peer = self.voice_provider(cx);
        let source = peer.as_ref().map_or(self, |peer| peer.read(cx));
        source.voice_button("session.voice.hold_tooltip", |button, _| button, toggle, cx)
    }

    /// That button for any input, which `toggle`s its own dictation. `idle`
    /// is the text that says what it does.
    pub(crate) fn voice_button(
        &self,
        idle: &'static str,
        dress: Dress,
        toggle: impl Fn(&mut Window, &mut App) + 'static,
        cx: &App,
    ) -> Option<AnyElement> {
        let voice = self.desktop.voice();
        if !voice.available() {
            return None;
        }
        let machine = voice.machine();
        let starting = machine.phase() == VoicePhase::Starting && !voice.start_unconfirmed();
        // `live`: the mic is, or may still be, open. `keyed`: the tooltip adds
        // Voice's keys, which the name leaves out.
        let (icon, live, tip, active, keyed) = if machine.installing() {
            let installing = language::text(cx, "session.voice.installing");
            let tip = match machine.download().filter(|d| d.total_bytes > 0) {
                Some(d) => format!(
                    "{installing} ({}%)",
                    (d.done_bytes * 100 / d.total_bytes).min(100)
                ),
                None => installing,
            };
            (IconName::Download, false, tip, false, false)
        } else {
            match machine.phase() {
                VoicePhase::Transcribing => (
                    IconName::LoaderCircle,
                    false,
                    language::text(cx, "session.voice.transcribing"),
                    false,
                    false,
                ),
                VoicePhase::Starting if voice.start_unconfirmed() => (
                    IconName::Mic,
                    true,
                    language::text(cx, "session.voice.unconfirmed"),
                    true,
                    false,
                ),
                VoicePhase::Starting => (
                    IconName::LoaderCircle,
                    false,
                    language::text(cx, "session.voice.starting"),
                    false,
                    false,
                ),
                VoicePhase::Recording => (
                    // Not a stop square: the agent's stop, beside it, is one.
                    IconName::Mic,
                    true,
                    format!(
                        "{} · {}",
                        language::text(cx, "session.voice.listening"),
                        language::text(cx, "session.voice.stop_tooltip")
                    ),
                    true,
                    false,
                ),
                VoicePhase::Idle => (IconName::Mic, false, language::text(cx, idle), true, true),
            }
        };
        let button = dress(ActionButton::new("voice").small(), false)
            .rounded_full()
            .icon(Icon::new(icon))
            .large_icon();
        let button = if live { button.danger() } else { button };
        let button = if keyed {
            button.action_tooltip(tip.clone(), &ToggleVoice, Some(CONTEXT), cx)
        } else {
            button.tooltip(tip.clone())
        };
        let button = button
            .disabled(!active)
            .debug_selector(|| "voice-button".into())
            .on_click(move |event, window, cx| {
                // A fast backend can open the mic between two clicks.
                if event.click_count() > 1 {
                    return;
                }
                toggle(window, cx);
            })
            .into_any_element();
        // Only an open mic has a halo, and only the halo moves: the button
        // stays solid. Opening and decoding are busy states, not stop buttons.
        Some(if starting || machine.phase() == VoicePhase::Transcribing {
            let (id, selector) = if starting {
                ("voice-starting", "voice-starting")
            } else {
                ("voice-transcribing", "voice-button")
            };
            div()
                .id(id)
                .debug_selector(move || selector.into())
                .size(rems(28. / 16.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .child(ui::spinner(gpui_kit::component::Size::Medium, ui::accent()))
                .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                .into_any_element()
        } else if machine.phase() == VoicePhase::Recording {
            // At rest in silence, so the user sees whether they are heard.
            let level = machine.level();
            let reach = level.map_or(3., |level| f32::from(level) * 0.6);
            let halo = div()
                .debug_selector(move || {
                    let name = if level.is_some() {
                        "voice-level"
                    } else {
                        "voice-recording-pulse"
                    };
                    name.into()
                })
                .absolute()
                .inset(rems(-reach / 16.))
                .rounded_full()
                .bg(ui::danger().opacity(0.4));
            div()
                .relative()
                .flex_none()
                .child(match level {
                    Some(_) => halo,
                    None => ui::pulse(halo),
                })
                .child(button)
                .into_any_element()
        } else {
            button
        })
    }

    /// The app's own confirmation before the model download: it names the
    /// size and that everything stays local, before anything is sent.
    pub(super) fn render_voice_confirm(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let confirms = self
            .borrowed
            .as_ref()
            .and_then(|v| v.lender.upgrade())
            .is_some_and(|peer| peer.read(cx).lent_voice_confirms());
        if !confirms && (!self.desktop.voice().confirming() || self.voice_lent.is_some()) {
            return None;
        }
        let weak = cx.entity().downgrade();
        Some(voice_confirm_card(
            |button, _| button,
            Rc::new(move |approved, _, cx| {
                let _ = weak.update(cx, |this, cx| {
                    if approved {
                        this.confirm_voice_install(cx);
                    } else {
                        this.dismiss_voice_install(cx);
                    }
                });
            }),
            cx,
        ))
    }
}

/// The confirmation card: approving queues `voice_install`, declining sends
/// nothing. The download's progress shows in the mic button afterwards.
pub(crate) fn voice_confirm_card(dress: Dress, on_answer: Answer, cx: &App) -> AnyElement {
    let approve = on_answer.clone();
    let decline = on_answer;
    let card = v_flex()
        .w_full()
        .gap_3()
        .p_4()
        .rounded_2xl()
        .border_1()
        .border_color(ui::accent().opacity(0.45))
        .bg(ui::surface())
        .shadow_lg()
        .child(
            h_flex()
                .gap_2p5()
                .child(
                    div()
                        .size(rems(28. / 16.))
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded_lg()
                        .bg(ui::accent().opacity(0.12))
                        .child(
                            Icon::new(IconName::Download)
                                .small()
                                .text_color(ui::accent_icon_tinted()),
                        ),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(rems(14. / 16.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(ui::fg())
                        .child(language::text(cx, "session.voice.install_title")),
                ),
        )
        .child(
            div()
                .text_size(rems(13. / 16.))
                .text_color(ui::muted())
                .whitespace_normal()
                .child(language::text(cx, "session.voice.install_message")),
        )
        .child(
            h_flex()
                .gap_2()
                .child(
                    dress(ActionButton::new("voice-install-confirm").primary(), true)
                        .small()
                        .icon(Icon::new(IconName::Check))
                        .label(language::text(cx, "session.voice.install_confirm"))
                        .debug_selector(|| "voice-install-confirm".into())
                        .on_click(move |_, window, cx| approve(true, window, cx)),
                )
                .child(
                    dress(ActionButton::new("voice-install-cancel"), false)
                        .small()
                        .label(language::text(cx, "session.voice.install_cancel"))
                        .debug_selector(|| "voice-install-cancel".into())
                        .on_click(move |_, window, cx| decline(false, window, cx)),
                ),
        );
    ui::pop_in(ElementId::Name("voice-confirm-card".into()), card).into_any_element()
}
