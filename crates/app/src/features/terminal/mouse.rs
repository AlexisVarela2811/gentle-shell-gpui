//! Mouse reports to the program in the pane, as xterm encodes them: the
//! encoding follows the modes the program asked for.

use gpui_kit::{Modifiers, MouseButton};
use rio_vt::crosswords::Mode;

/// The wheel, as a button.
pub(crate) const WHEEL_UP: u8 = 64;
pub(crate) const WHEEL_DOWN: u8 = 65;

/// The bit a report of the pointer moving carries (`MOUSE_DRAG`,
/// `MOUSE_MOTION`).
pub(crate) const MOTION: u8 = 32;

/// With no button held, a move reports this button.
pub(crate) const NO_BUTTON: u8 = 3;

/// `button`, as xterm numbers the buttons: left 0, middle 1, right 2. The
/// navigate buttons are not reported.
pub(crate) fn code(button: MouseButton) -> Option<u8> {
    match button {
        MouseButton::Left => Some(0),
        MouseButton::Middle => Some(1),
        MouseButton::Right => Some(2),
        MouseButton::Navigate(_) => None,
    }
}

/// The modifier bits of a GPUI event, as xterm numbers them: Shift 4,
/// Alt 8, Ctrl 16.
pub(crate) fn modifiers(modifiers: &Modifiers) -> u8 {
    u8::from(modifiers.shift) * 4 + u8::from(modifiers.alt) * 8 + u8::from(modifiers.control) * 16
}

/// `button` at `column` and `row` (0-based cells), pressed or released, as
/// the program's modes ask: SGR (`SGR_MOUSE`), else UTF-8 (`UTF8_MOUSE`),
/// else the normal encoding. `button` carries [`MOTION`] for a move.
/// None when nothing is reported: a release under `MOUSE_REPORT_X10`.
pub(crate) fn encode(
    mode: Mode,
    button: u8,
    modifiers: u8,
    column: usize,
    row: usize,
    pressed: bool,
) -> Option<Vec<u8>> {
    // X10 programs hear no release.
    if !pressed && mode.contains(Mode::MOUSE_REPORT_X10) {
        return None;
    }
    // The older encodings have no letter for a release: it is button 3 up.
    // SGR has one (`m`), and keeps the button, as iTerm2 does: a program
    // that reads the release's button then still knows which one it was.
    let released = !pressed && !mode.contains(Mode::SGR_MOUSE);
    let button = (if released { 3 } else { button }) + modifiers;
    // Cells are told 1-based.
    let column = column as u32 + 1;
    let row = row as u32 + 1;
    if mode.contains(Mode::SGR_MOUSE) {
        let kind = if pressed { 'M' } else { 'm' };
        return Some(format!("\x1b[<{button};{column};{row}{kind}").into_bytes());
    }
    // The older encodings put each value 32 past itself.
    let (button, column, row) = (button + 32, column + 32, row + 32);
    if mode.contains(Mode::UTF8_MOUSE) {
        let value = |value: u32| char::from_u32(value).map(|c| c.to_string());
        let text = value(u32::from(button))? + &value(column)? + &value(row)?;
        return Some(format!("\x1b[M{text}").into_bytes());
    }
    // Past what a byte holds, the normal encoding has nothing to say.
    Some(vec![
        0x1b,
        b'[',
        b'M',
        button,
        u8::try_from(column).ok()?,
        u8::try_from(row).ok()?,
    ])
}
#[cfg(test)]
mod tests {
    use super::{MOTION, NO_BUTTON, WHEEL_DOWN, WHEEL_UP, encode, modifiers};
    use gpui_kit::Modifiers;
    use rio_vt::crosswords::Mode;

    #[test]
    fn the_modifier_bits_follow_xterm() {
        assert_eq!(modifiers(&Modifiers::none()), 0);
        assert_eq!(modifiers(&Modifiers::shift()), 4);
        assert_eq!(modifiers(&Modifiers::alt()), 8);
        assert_eq!(modifiers(&Modifiers::control()), 16);
        assert_eq!(
            modifiers(&Modifiers {
                shift: true,
                alt: true,
                control: true,
                ..Modifiers::none()
            }),
            28
        );
        // The command key is not one of them.
        assert_eq!(modifiers(&Modifiers::command()), 0);
    }

    #[test]
    fn the_wheel_is_two_buttons_and_a_move_carries_its_bit() {
        assert_eq!((WHEEL_UP, WHEEL_DOWN), (64, 65));
        assert_eq!((MOTION, NO_BUTTON), (32, 3));
    }

    #[test]
    fn sgr_wins_over_the_older_encodings() {
        let sgr = Mode::SGR_MOUSE | Mode::UTF8_MOUSE;
        assert_eq!(
            encode(sgr, 0, 0, 0, 0, true),
            Some(b"\x1b[<0;1;1M".to_vec())
        );
        assert_eq!(
            encode(sgr, 1 | MOTION, 28, 4, 2, true),
            Some(b"\x1b[<61;5;3M".to_vec())
        );
        assert_eq!(
            encode(sgr, 2, 0, 4, 2, false),
            Some(b"\x1b[<2;5;3m".to_vec())
        );
        assert_eq!(
            encode(sgr, WHEEL_UP, 0, 4, 2, true),
            Some(b"\x1b[<64;5;3M".to_vec())
        );
    }

    #[test]
    fn utf8_is_code_points_and_normal_is_bytes_both_32_past_the_place() {
        let utf8 = Mode::MOUSE_REPORT_CLICK | Mode::UTF8_MOUSE;
        assert_eq!(
            encode(utf8, 0, 0, 100, 2, true),
            Some(b"\x1b[M \xc2\x85#".to_vec())
        );
        assert_eq!(
            encode(utf8, 0, 0, 100, 2, false),
            Some(b"\x1b[M#\xc2\x85#".to_vec())
        );
        let normal = Mode::MOUSE_REPORT_CLICK;
        assert_eq!(
            encode(normal, 1, 4, 4, 2, true),
            Some(b"\x1b[M%%#".to_vec())
        );
        assert_eq!(
            encode(normal, 2, 0, 4, 2, false),
            Some(b"\x1b[M#%#".to_vec())
        );
        assert_eq!(
            encode(normal, WHEEL_DOWN, 0, 4, 3, true),
            Some(b"\x1b[Ma%$".to_vec())
        );
        // Past what a byte holds, the normal encoding has nothing to say.
        assert_eq!(encode(normal, 0, 0, 223, 0, true), None);
    }

    #[test]
    fn a_legacy_release_is_button_3_whatever_was_pressed() {
        let normal = Mode::MOUSE_REPORT_CLICK;
        // Middle and right release as button 3, plus the modifiers.
        assert_eq!(
            encode(normal, 1, 4, 4, 2, false),
            Some(b"\x1b[M'%#".to_vec())
        );
        assert_eq!(
            encode(normal, 2, 0, 4, 2, false),
            Some(b"\x1b[M#%#".to_vec())
        );
        // SGR keeps the button it was.
        assert_eq!(
            encode(Mode::SGR_MOUSE, 2, 0, 4, 2, false),
            Some(b"\x1b[<2;5;3m".to_vec())
        );
    }

    #[test]
    fn x10_hears_no_release() {
        let x10 = Mode::MOUSE_REPORT_X10;
        assert_eq!(encode(x10, 0, 0, 0, 0, true), Some(b"\x1b[M !!".to_vec()));
        assert_eq!(encode(x10, 0, 0, 0, 0, false), None);
        let x10_sgr = Mode::MOUSE_REPORT_X10 | Mode::SGR_MOUSE;
        assert_eq!(
            encode(x10_sgr, 0, 0, 0, 0, true),
            Some(b"\x1b[<0;1;1M".to_vec())
        );
        assert_eq!(encode(x10_sgr, 0, 0, 0, 0, false), None);
    }
}
