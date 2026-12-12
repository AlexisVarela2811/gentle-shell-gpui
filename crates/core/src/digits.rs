//! Digit grouping shared by every screen that draws a long number, so a
//! count reads the same in the git activity heading and the session totals.

/// `digits` grouped in threes from the right with `separator`:
/// `("1748", ",")` → `"1,748"`. Anything that is not a plain run of ASCII
/// digits is returned untouched, so a caller never mangles text it did not
/// expect.
pub fn group_digits(digits: &str, separator: &str) -> String {
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return digits.to_owned();
    }
    let mut grouped = String::with_capacity(digits.len() + digits.len() / 3 * separator.len());
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            grouped.push_str(separator);
        }
        grouped.push(digit);
    }
    grouped
}

#[cfg(test)]
mod tests {
    use super::group_digits;

    #[test]
    fn groups_in_threes_from_the_right() {
        assert_eq!(group_digits("1748", ","), "1,748");
        assert_eq!(group_digits("1000000", "\u{A0}"), "1\u{A0}000\u{A0}000");
        assert_eq!(group_digits("999", ","), "999");
        assert_eq!(group_digits("0", ","), "0");
    }

    #[test]
    fn leaves_anything_but_digits_untouched() {
        assert_eq!(group_digits("", ","), "");
        assert_eq!(group_digits("12a4", ","), "12a4");
        assert_eq!(group_digits("-1000", ","), "-1000");
    }
}
