//! The plan's limits in agy's answer to `/usage`, which is a text for people.
//! Only what reads exactly as 1.6.4 writes it counts; the rest is left out.

use serde_json::{Value, json};

/// Whether this text is that answer, which comes whole and in no message.
pub(super) fn is_answer(update: &Value) -> bool {
    let text = update["content"]["text"].as_str().unwrap_or_default();
    update["messageId"].is_null() && text.lines().next() == Some("### Session")
}

/// The limits as Gentle Shell tells them: one for each group of models, with
/// its windows.
pub(super) fn read(answer: &str) -> Vec<Value> {
    let quota = answer.lines().skip_while(|line| *line != "### Quota");
    let quota = quota.skip(1).take_while(|line| !line.starts_with('#'));
    // One without a name we understand has none, so that its windows aren't
    // taken for the group's before.
    let mut groups: Vec<(Option<&str>, Vec<Value>)> = Vec::new();
    for line in quota.filter(|line| !line.trim().is_empty()) {
        if let Some(text) = line.strip_prefix("  - ") {
            if let Some((_, windows)) = groups.last_mut() {
                windows.extend(window(text));
            }
        } else {
            let name = line.strip_prefix("- **");
            groups.push((name.and_then(|name| name.strip_suffix("**")), Vec::new()));
        }
    }
    let groups = groups.into_iter();
    let groups = groups.filter(|(_, windows)| !windows.is_empty());
    groups
        .filter_map(|(name, mut windows)| {
            windows.sort_by_key(|window| window["windowSeconds"].as_u64());
            let mut used = windows.iter().map(|window| &window["usedPercent"]);
            let reached = used.any(|used| *used == 100.0);
            Some(json!({"name": name?, "limitReached": reached, "windows": windows}))
        })
        .collect()
}

/// `Weekly Limit Remaining: 92% (resets 2027-01-04 18:36 CET)`, where the
/// reset can be missing.
fn window(text: &str) -> Option<Value> {
    let (name, rest) = text.split_once(" Limit Remaining: ")?;
    let (label, seconds) = match name {
        "Five Hour" => ("5h", 5 * 3_600),
        "Weekly" => ("7d", 7 * 86_400),
        _ => return None,
    };
    let (left, resets) = rest.split_once('%')?;
    let left: f64 = left.parse().ok()?;
    if !(0.0..=100.0).contains(&left) {
        return None;
    }
    let resets = match resets {
        "" => None,
        _ => local_ms(resets.strip_prefix(" (resets ")?.strip_suffix(')')?),
    };
    Some(
        json!({"label": label, "usedPercent": 100.0 - left, "windowSeconds": seconds,
        "resetAt": resets}),
    )
}

/// `2027-01-04 18:36 CET` in Unix milliseconds. It is this computer's time:
/// the letters of a zone can be of more than one.
fn local_ms(text: &str) -> Option<i64> {
    let (date, time) = text.split_once(' ')?;
    let (time, zone) = time.split_once(' ')?;
    // `CET` or `-03`, and not `PM CET`.
    let is_zone = |it: char| it.is_ascii_uppercase() || it.is_ascii_digit() || "+-".contains(it);
    if !zone.chars().all(is_zone) || matches!(zone, "AM" | "PM") {
        return None;
    }
    let numbers = |text: &str, by| -> Option<Vec<u16>> {
        text.split(by).map(|part| part.parse().ok()).collect()
    };
    let (date, time) = (numbers(date, '-')?, numbers(time, ':')?);
    let ([year, month, day], [hour, minute]) = (&*date, &*time) else {
        return None;
    };
    unix_ms([*year, *month, *day, *hour, *minute])
}

/// This computer's year, month, day, hour and minute.
#[cfg(unix)]
fn unix_ms(local: [u16; 5]) -> Option<i64> {
    let [year, month, day, hour, minute] = local.map(libc::c_int::from);
    // SAFETY: zeros are a valid `tm`.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    (tm.tm_year, tm.tm_mon, tm.tm_mday) = (year - 1900, month - 1, day);
    (tm.tm_hour, tm.tm_min) = (hour, minute);
    // Whether it is summer's.
    tm.tm_isdst = -1;
    let asked = (tm.tm_mon, tm.tm_mday, tm.tm_hour, tm.tm_min);
    // SAFETY: `mktime` only reads and writes the `tm` it is given.
    let seconds = unsafe { libc::mktime(&mut tm) };
    // It makes another time of one there isn't.
    let is_real = seconds != -1 && asked == (tm.tm_mon, tm.tm_mday, tm.tm_hour, tm.tm_min);
    is_real.then_some(seconds * 1_000)
}

/// This computer's year, month, day, hour and minute.
#[cfg(windows)]
fn unix_ms([year, month, day, hour, minute]: [u16; 5]) -> Option<i64> {
    use windows::Win32::Foundation::{FILETIME, SYSTEMTIME};
    use windows::Win32::System::Time::{SystemTimeToFileTime, TzSpecificLocalTimeToSystemTime};
    let local = SYSTEMTIME {
        wYear: year,
        wMonth: month,
        wDay: day,
        wHour: hour,
        wMinute: minute,
        ..Default::default()
    };
    let (mut utc, mut file) = (SYSTEMTIME::default(), FILETIME::default());
    // SAFETY: both only read their first time and write their second, which
    // live through the calls. No zone is this computer's.
    unsafe {
        TzSpecificLocalTimeToSystemTime(None, &local, &mut utc).ok()?;
        SystemTimeToFileTime(&utc, &mut file).ok()?;
    }
    // In 100 ns since 1601.
    let ticks = (i64::from(file.dwHighDateTime) << 32) | i64::from(file.dwLowDateTime);
    Some(ticks / 10_000 - 11_644_473_600_000)
}
