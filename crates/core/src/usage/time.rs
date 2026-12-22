//! Time helpers (no date crate: ISO-8601 UTC strings and civil-day math).

pub(super) const MINUTE: i64 = 60;
pub(super) const HOUR: i64 = 3_600;
pub const DAY: i64 = 86_400;
pub(super) const WEEK: i64 = 604_800;

pub fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

pub fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (
        if month <= 2 {
            yoe + era * 400 + 1
        } else {
            yoe + era * 400
        },
        month,
        day,
    )
}

/// `YYYY-MM-DD[THH:MM[:SS[.fff]]][Z|±HH:MM|±HHMM]` → Unix milliseconds.
/// A missing offset is read as UTC (Pi always writes `toISOString()`).
pub fn parse_iso_ms(text: &str) -> Option<i64> {
    let s = text.trim().as_bytes();
    let digits = |from: usize, len: usize| -> Option<i64> {
        let slice = s.get(from..from + len)?;
        slice
            .iter()
            .all(u8::is_ascii_digit)
            .then(|| slice.iter().fold(0i64, |n, d| n * 10 + (d - b'0') as i64))
    };
    let (year, month, day) = (digits(0, 4)?, digits(5, 2)?, digits(8, 2)?);
    if s.get(4) != Some(&b'-')
        || s.get(7) != Some(&b'-')
        || !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
    {
        return None;
    }
    let mut ms = days_from_civil(year, month, day) * DAY * 1000;
    if s.len() == 10 {
        return Some(ms);
    }
    if !matches!(s.get(10), Some(b'T' | b't' | b' ')) || s.get(13) != Some(&b':') {
        return None;
    }
    let (hour, minute) = (digits(11, 2)?, digits(14, 2)?);
    let mut at = 16;
    let mut second = 0;
    if s.get(at) == Some(&b':') {
        second = digits(17, 2)?;
        at = 19;
    }
    let mut frac_ms = 0i64;
    if s.get(at) == Some(&b'.') {
        at += 1;
        let start = at;
        while s.get(at).is_some_and(u8::is_ascii_digit) {
            at += 1;
        }
        if at == start {
            return None;
        }
        let padded: String = std::str::from_utf8(&s[start..at])
            .ok()?
            .chars()
            .chain("000".chars())
            .take(3)
            .collect();
        frac_ms = padded.parse().ok()?;
    }
    if hour > 23 || minute > 59 || second > 60 {
        return None;
    }
    ms += ((hour * 60 + minute) * 60 + second) * 1000 + frac_ms;
    let offset_s = match s.get(at) {
        None => 0,
        Some(b'Z' | b'z') if at + 1 == s.len() => 0,
        Some(sign @ (b'+' | b'-')) => {
            let h = digits(at + 1, 2)?;
            let (m, end) = if s.get(at + 3) == Some(&b':') {
                (digits(at + 4, 2)?, at + 6)
            } else {
                (digits(at + 3, 2)?, at + 5)
            };
            if end != s.len() {
                return None;
            }
            let total = (h * 60 + m) * 60;
            if *sign == b'+' { total } else { -total }
        }
        _ => return None,
    };
    Some(ms - offset_s * 1000)
}

/// Unix milliseconds → `2024-12-03T14:35:00.000Z`, the form JavaScript's
/// `toISOString()` writes (Pi's entry timestamps).
pub fn format_iso_ms(ms: i64) -> String {
    let secs = ms.div_euclid(1000);
    let (year, month, day) = civil_from_days(secs.div_euclid(DAY));
    let rem = secs.rem_euclid(DAY);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z",
        rem / HOUR,
        rem % HOUR / MINUTE,
        rem % MINUTE,
        ms.rem_euclid(1000)
    )
}

pub fn local_day(ms: i64, offset_secs: i64) -> i64 {
    (ms.div_euclid(1000) + offset_secs).div_euclid(DAY)
}

/// The local time of day of `ms` (Unix milliseconds), `offset_secs` from
/// UTC, on a 12-hour clock: `5:30 p.m.`, `12:05 a.m.`.
pub fn clock(ms: i64, offset_secs: i64) -> String {
    let time_of_day = (ms.div_euclid(1000) + offset_secs).rem_euclid(DAY);
    let (mut hour, minute) = (time_of_day / HOUR, (time_of_day % HOUR) / MINUTE);
    let meridiem = if hour >= 12 { "p.m." } else { "a.m." };
    if hour >= 12 {
        hour -= 12;
    }
    if hour == 0 {
        hour = 12;
    }
    format!("{hour}:{minute:02} {meridiem}")
}

/// [`clock`] as the interface language writes it: `5:30 p.m.` on a 12-hour clock
/// (`usage.clock.hours` is `12`), `17:30` on a 24-hour one.
pub fn clock_text(ms: i64, offset_secs: i64, text: &dyn Fn(&'static str) -> String) -> String {
    let time_of_day = (ms.div_euclid(1000) + offset_secs).rem_euclid(DAY);
    let (mut hour, minute) = (time_of_day / HOUR, (time_of_day % HOUR) / MINUTE);
    if text("usage.clock.hours") == "24" {
        return format!("{hour}:{minute:02}");
    }
    let meridiem = text(if hour >= 12 {
        "usage.clock.pm"
    } else {
        "usage.clock.am"
    });
    if hour >= 12 {
        hour -= 12;
    }
    if hour == 0 {
        hour = 12;
    }
    format!("{hour}:{minute:02} {meridiem}")
}

/// "Mar 4" in English, for the remote session status, which is not in the
/// catalog yet; everything else draws dates with [`short_date`].
pub fn day_label(day: i64) -> String {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let (_, month, day) = civil_from_days(day);
    format!("{} {day}", MONTHS[(month - 1) as usize])
}

/// The twelve month names, in the catalog (`date.month.1` … `date.month.12`).
pub const MONTH_KEYS: [&str; 12] = [
    "date.month.1",
    "date.month.2",
    "date.month.3",
    "date.month.4",
    "date.month.5",
    "date.month.6",
    "date.month.7",
    "date.month.8",
    "date.month.9",
    "date.month.10",
    "date.month.11",
    "date.month.12",
];

/// "Mar 4", or "4 mar" where the interface language writes the day first.
///
/// A date has no word at either end, so which of its two parts leads cannot be
/// read off a prefix and a suffix the way the catalog places a count: the
/// order itself is text, `date.order`.
pub fn short_date(day: i64, text: &dyn Fn(&'static str) -> String) -> String {
    let (_, month, date) = civil_from_days(day);
    let month = text(MONTH_KEYS[(month - 1) as usize]);
    if text("date.order") == "day-month" {
        format!("{date} {month}")
    } else {
        format!("{month} {date}")
    }
}

/// "Mar 2026".
pub fn month_label(day: i64, text: &dyn Fn(&'static str) -> String) -> String {
    let (year, month, _) = civil_from_days(day);
    format!("{} {year}", text(MONTH_KEYS[(month - 1) as usize]))
}

#[cfg(test)]
mod tests {
    use super::{
        civil_from_days, days_from_civil, format_iso_ms, month_label, parse_iso_ms, short_date,
    };
    use crate::usage::subscription::{format_reset, window_label};

    #[test]
    fn iso_formatting_reads_back_as_the_same_instant() {
        assert_eq!(format_iso_ms(0), "1970-01-01T00:00:00.000Z");
        assert_eq!(format_iso_ms(1_733_236_500_007), "2024-12-03T14:35:00.007Z");
        // Leap day, and the last millisecond of a year.
        assert_eq!(format_iso_ms(1_709_210_096_789), "2024-02-29T12:34:56.789Z");
        assert_eq!(format_iso_ms(1_735_689_599_999), "2024-12-31T23:59:59.999Z");
        for ms in [NOW, 951_782_400_000, 4_102_444_799_999] {
            assert_eq!(parse_iso_ms(&format_iso_ms(ms)), Some(ms));
        }
    }

    const NOW: i64 = 1_762_400_000_000;

    /// The words each key is drawn with in one language.
    fn read(language: &'static str) -> impl Fn(&'static str) -> String {
        let catalog = crate::locale::Catalog::builtin();
        move |key| catalog.text(language, key).to_string()
    }

    #[test]
    fn a_date_reads_as_its_language_writes_it() {
        let day = days_from_civil(2026, 3, 4);
        assert_eq!(short_date(day, &read("en")), "Mar 4");
        assert_eq!(short_date(day, &read("es")), "4 mar");
        assert_eq!(month_label(day, &read("en")), "Mar 2026");
        assert_eq!(month_label(day, &read("es")), "mar 2026");
    }

    #[test]
    fn iso_timestamps_and_resets() {
        assert_eq!(parse_iso_ms("1970-01-01T00:00:00.000Z"), Some(0));
        assert_eq!(
            parse_iso_ms("2025-11-06T12:34:56.789Z"),
            Some(1_762_432_496_789)
        );
        assert_eq!(
            parse_iso_ms("2025-11-06T14:34:56.789+02:00"),
            Some(1_762_432_496_789)
        );
        assert_eq!(parse_iso_ms("2025-11-06"), Some(1_762_387_200_000));
        assert_eq!(parse_iso_ms("nope"), None);
        assert_eq!(civil_from_days(days_from_civil(2024, 2, 29)), (2024, 2, 29));
        assert_eq!(
            format_reset(Some(NOW + 30 * 60_000), NOW, &read("en")),
            "resets in 30m"
        );
        assert_eq!(
            format_reset(Some(NOW + (2 * 3600 + 5 * 60) * 1000), NOW, &read("en")),
            "resets in 2h 5m"
        );
        assert_eq!(
            format_reset(Some(NOW + (3 * 86400 + 4 * 3600) * 1000), NOW, &read("en")),
            "resets in 3d 4h"
        );
        assert_eq!(format_reset(Some(NOW - 1), NOW, &read("en")), "resets now");
        assert_eq!(window_label(18_000), "5h");
        assert_eq!(window_label(604_800), "week");
    }
}
