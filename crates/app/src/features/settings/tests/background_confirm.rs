//! Gentle Shell's background-subagents confirmation in Configuration ›
//! Agents › Gentle AI (#673): while it waits, the switch says so and takes no
//! click, and the confirmation sits right under it, headed in the interface
//! language with Gentle Shell's own words kept as sent.

use gpui_kit::{Entity, Modifiers, TestAppContext, VisualTestContext, px, size};
use pi_rpc::desktop_rpc::{BackgroundConfirmation, BackgroundPolicy as ShellPolicy};

use super::super::SettingsView;
use super::super::navigation::SettingsPage;
use crate::features::workspace::{isolate_test_homes, settings_capture_window};

const TITLE: &str = "Turn background subagents off machine-wide?";
const MESSAGE: &str = "Helpers launched from now on wait for their answer.";

fn draw(cx: &mut VisualTestContext) {
    // The first frame measures the page; the second draws for it.
    for _ in 0..2 {
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
    }
}

/// Configuration open on Agents › Gentle AI, in `language`, with the switch
/// on and Gentle Shell's confirmation to turn it off waiting.
fn confirming(
    language: &str,
    cx: &mut TestAppContext,
) -> (Entity<SettingsView>, VisualTestContext) {
    let (settings, mut cx) = settings_capture_window(cx);
    cx.simulate_resize(size(px(1280.), px(900.)));
    cx.update(|_, cx| {
        crate::shared::language::use_for_test(language, cx);
        settings.update(cx, |this, cx| {
            this.page = SettingsPage::AgentsGentleAi;
            if let Some(snapshot) = this.snapshot.as_mut() {
                snapshot.background_subagents.on = true;
            }
            this.background.confirmation = Some((
                ShellPolicy::Off,
                BackgroundConfirmation {
                    title: TITLE.into(),
                    message: MESSAGE.into(),
                    token: "t1".into(),
                },
            ));
            cx.notify();
        })
    });
    draw(&mut cx);
    (settings, cx)
}

#[gpui::test]
fn a_waiting_confirmation_sits_under_its_switch_in_the_interface_language(cx: &mut TestAppContext) {
    if isolate_test_homes(
        "features::settings::background::confirm_tests::a_waiting_confirmation_sits_under_its_switch_in_the_interface_language",
    ) {
        return;
    }
    let (settings, mut cx) = confirming("es", cx);

    // The switch row says a change waits, in the interface language.
    assert!(
        cx.debug_bounds("background-subagents-waiting:Confirma abajo")
            .is_some(),
        "the switch row shows the pending hint"
    );
    // The confirmation follows the switch's row, before any other row.
    let row = cx.debug_bounds("background-subagents-row").expect("row");
    let card = cx.debug_bounds("background-confirm-card").expect("card");
    assert!(
        card.top() >= row.bottom() && card.top() - row.bottom() < px(8.),
        "the card is right under the switch row: row={row:?} card={card:?}"
    );
    // Headed by the app in Spanish; Gentle Shell's words exactly as sent.
    for selector in [
        "background-confirm-heading:Confirma el cambio",
        "background-confirm-title:Turn background subagents off machine-wide?",
        "background-confirm-message:Helpers launched from now on wait for their answer.",
    ] {
        assert!(cx.debug_bounds(selector).is_some(), "{selector}");
    }

    // The switch takes no click while the confirmation waits.
    let switch = cx
        .debug_bounds("background-subagents-switch")
        .expect("switch");
    cx.simulate_click(switch.center(), Modifiers::none());
    draw(&mut cx);
    settings.read_with(&cx, |s, _| {
        assert!(s.background.confirmation.is_some(), "still waiting");
        assert!(!s.background.pending, "nothing was asked");
        assert!(s.background.note.is_none());
    });
}

/// Cancel sends nothing and frees the switch; the answer buttons still
/// answer as before.
#[gpui::test]
fn cancelling_the_confirmation_sends_nothing_and_frees_the_switch(cx: &mut TestAppContext) {
    if isolate_test_homes(
        "features::settings::background::confirm_tests::cancelling_the_confirmation_sends_nothing_and_frees_the_switch",
    ) {
        return;
    }
    let (settings, mut cx) = confirming("en", cx);
    assert!(
        cx.debug_bounds("background-subagents-waiting:Confirm below")
            .is_some()
    );
    assert!(
        cx.debug_bounds("background-confirm-heading:Confirm the change")
            .is_some()
    );
    let cancel = cx.debug_bounds("background-cancel").expect("cancel");
    cx.simulate_click(cancel.center(), Modifiers::none());
    draw(&mut cx);
    settings.read_with(&cx, |s, _| {
        assert!(s.background.confirmation.is_none());
        assert!(!s.background.pending);
        assert!(s.background.ticket.is_none(), "nothing was sent");
    });
    assert!(cx.debug_bounds("background-confirm-card").is_none());
    assert!(
        cx.debug_bounds("background-subagents-waiting:Confirm below")
            .is_none()
    );
}

/// Approving takes the confirmation and starts the resend with its token.
#[gpui::test]
fn approving_the_confirmation_takes_it_and_resends(cx: &mut TestAppContext) {
    if isolate_test_homes(
        "features::settings::background::confirm_tests::approving_the_confirmation_takes_it_and_resends",
    ) {
        return;
    }
    let (settings, mut cx) = confirming("en", cx);
    let confirm = cx.debug_bounds("background-confirm").expect("confirm");
    cx.simulate_click(confirm.center(), Modifiers::none());
    draw(&mut cx);
    settings.read_with(&cx, |s, _| {
        assert!(s.background.confirmation.is_none());
        assert!(s.background.pending, "the resend is under way");
    });
    assert!(cx.debug_bounds("background-confirm-card").is_none());
}
