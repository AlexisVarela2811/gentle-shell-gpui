use super::{remote, sweep_setting_row};
use crate::shared::language::set_language;
use gpui_kit::{Context, IntoElement, Render, TestAppContext, Window, px, size};

const DETAIL: &str = "Fixture machine refused the timeout: complete reason";
const ERROR: &str =
    "idle-timeout:fixture:error:Fixture machine refused the timeout: complete reason";
const TEXT: &str = "remote-error-detail:Fixture machine refused the timeout: complete reason";

struct TimeoutRow(remote::IdleTimeout);

impl Render for TimeoutRow {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        sweep_setting_row("fixture", remote::SweepSetting::IdleTimeout, &self.0, cx)
    }
}

#[gpui::test]
fn remote_machine_timeout_error_renders_complete_detail_and_clears_on_recovery(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_kit::init);
    let (row, cx) = cx.add_window_view(|_, _| {
        let mut timeout = remote::IdleTimeout::default();
        timeout.error = Some(DETAIL.into());
        TimeoutRow(timeout)
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds(ERROR).is_some(), "machine error notice");
    assert!(cx.debug_bounds(TEXT).is_some(), "complete error detail");

    row.update(cx, |row, cx| {
        row.0.seconds = Some(300);
        row.0.error = None;
        cx.notify();
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds(ERROR).is_none(), "stale notice removed");
    assert!(cx.debug_bounds(TEXT).is_none(), "stale detail removed");
    assert!(cx.debug_bounds("idle-timeout:fixture").is_some());
}

struct CloseRow(remote::IdleTimeout);

impl Render for CloseRow {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        sweep_setting_row("fixture", remote::SweepSetting::CloseAsleep, &self.0, cx)
    }
}

/// Its long description wraps beside the picker, or over it in a narrow
/// window, and never pushes it out.
#[gpui::test]
fn close_asleep_row_keeps_its_picker_in_view_in_both_languages(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let (_row, cx) = cx.add_window_view(|_, _| {
        let mut timeout = remote::IdleTimeout::default();
        timeout.seconds = Some(86400);
        CloseRow(timeout)
    });
    for (language, picker) in [
        ("en", "close-asleep:fixture:After 24 hours"),
        ("es", "close-asleep:fixture:Después de 24 horas"),
    ] {
        for (width, rem) in [(320., 24.), (560., 16.), (1000., 12.8)] {
            cx.update(|window, cx| {
                set_language(language, cx);
                window.set_rem_size(px(rem));
                window.refresh();
            });
            cx.simulate_resize(size(px(width), px(900.)));
            cx.run_until_parked();
            let row = cx.debug_bounds("close-asleep:fixture").unwrap();
            let picker = cx.debug_bounds(picker).expect("the picker");
            assert!(
                row.right() <= px(width)
                    && row.left() <= picker.left()
                    && picker.right() <= row.right()
                    && picker.bottom() <= row.bottom(),
                "{language} at {width}, rem {rem}: {picker:?} in {row:?}"
            );
        }
    }
}
