use super::{error_notice, status_line, ui};
use gpui_kit::assets::IconName;
use gpui_kit::{Context, IntoElement, Render, TestAppContext, Window, px, size};

#[gpui::test]
fn machine_privacy_keeps_the_address(cx: &mut TestAppContext) {
    use crate::features::settings::navigation::SettingsPage;
    use crate::features::workspace::{isolate_test_homes, settings_capture_window};

    if isolate_test_homes(
        "features::settings::remote::notice_alignment_tests::machine_privacy_keeps_the_address",
    ) {
        return;
    }
    let (settings, mut cx) = settings_capture_window(cx);
    cx.simulate_resize(size(px(1280.), px(900.)));
    cx.update(|window, cx| {
        crate::features::remote::load(None, None, false, cx);
        settings.update(cx, |view, cx| {
            view.show_remote_access(cx);
            view.remote.machine_add.update(cx, |input, cx| {
                input.set_value("user@fixture", window, cx);
            });
        });
    });
    cx.run_until_parked();
    let link = cx.debug_bounds("machine-privacy").unwrap();
    cx.simulate_click(link.center(), gpui_kit::Modifiers::none());
    cx.run_until_parked();
    settings.update(&mut cx, |view, cx| {
        assert_eq!(view.page, SettingsPage::AboutApp);
        view.show_remote_access(cx);
        assert_eq!(
            view.remote.machine_add.read(cx).value().to_string(),
            "user@fixture"
        );
    });
}

struct Notice {
    error: bool,
    long: bool,
    rem: f32,
}

impl Render for Notice {
    fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        window.set_rem_size(px(self.rem));
        let text = if self.long {
            "A long notice with enough words to wrap across several lines in a narrow area and keep the icon aligned with the first line of the message"
        } else {
            "Listening successfully"
        };
        if self.error {
            error_notice(text)
        } else {
            status_line(IconName::CircleCheck, ui::success(), text.into())
        }
    }
}

#[gpui::test]
fn remote_notice_alignment_first_line(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let (view, cx) = cx.add_window_view(|_, _| Notice {
        error: false,
        long: false,
        rem: 16.,
    });
    for error in [false, true] {
        for long in [false, true] {
            view.update(cx, |view, cx| {
                view.error = error;
                view.long = long;
                cx.notify();
            });
            for width in [320., 960.] {
                for rem in [12.8, 16., 24.] {
                    cx.simulate_resize(size(px(width), px(900.)));
                    view.update(cx, |view, cx| {
                        view.rem = rem;
                        cx.notify();
                    });
                    cx.run_until_parked();
                    let icon = cx.debug_bounds("remote-notice-icon").unwrap();
                    let text = cx.debug_bounds("remote-notice-text").unwrap();
                    if !long {
                        assert!(
                            (f32::from(text.size.height) - rem).abs() <= 1.,
                            "text line height must follow rem: rem={rem} text={text:?}"
                        );
                    }
                    if long && width == 320. {
                        assert!(
                            text.size.height > px(rem * 1.5),
                            "long message must wrap: rem={rem} text={text:?}"
                        );
                    }
                    let line_center = text.origin.y + px(rem * 0.5);
                    assert!(
                        (f32::from(icon.center().y - line_center)).abs() <= rem * 0.04,
                        "error={error} long={long} width={width} rem={rem}: icon={icon:?} text={text:?}"
                    );
                }
            }
        }
    }
}
