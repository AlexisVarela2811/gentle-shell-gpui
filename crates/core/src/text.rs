//! One-line text for summaries, titles and chips.

/// The first line of `text`, cut to `max_chars` with `…` when it is longer
/// or when more lines follow.
pub fn first_line(text: &str, max_chars: usize) -> String {
    let line = text.lines().next().unwrap_or_default();
    if line.chars().count() > max_chars {
        let cut: String = line.chars().take(max_chars).collect();
        format!("{cut}…")
    } else if text.lines().nth(1).is_some() {
        format!("{line} …")
    } else {
        line.to_string()
    }
}

/// `text` with terminal styling removed: complete ANSI escape sequences (colors,
/// and strings such as OSC hyperlinks with their payload) and control characters
/// other than a tab or a line break never reach a label or a tooltip.
pub fn plain(text: &str) -> String {
    static ESCAPES: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(
            r"\x1b\[[0-?]*[ -/]*[@-~]|\x1b[\]PX^_][^\x07\x1b]*(\x07|\x1b\\)|\x1b[ -/]*[0-~]",
        )
        .expect("valid ANSI escape pattern")
    });
    static CONTROLS: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"[\p{Cc}&&[^\t\n]]").expect("valid control pattern")
    });
    CONTROLS
        .replace_all(&ESCAPES.replace_all(text, ""), "")
        .into_owned()
}

/// Elapsed seconds as a clock: `0:07`, `1:42`, `1:02:03`.
pub fn elapsed_clock(seconds: u64) -> String {
    let (hours, minutes, secs) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if hours > 0 {
        format!("{hours}:{minutes:02}:{secs:02}")
    } else {
        format!("{minutes}:{secs:02}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn elapsed_clock_shows_minutes_then_hours() {
        assert_eq!(elapsed_clock(0), "0:00");
        assert_eq!(elapsed_clock(7), "0:07");
        assert_eq!(elapsed_clock(102), "1:42");
        assert_eq!(elapsed_clock(3599), "59:59");
        assert_eq!(elapsed_clock(3600), "1:00:00");
        assert_eq!(elapsed_clock(3601), "1:00:01");
        assert_eq!(elapsed_clock(3723), "1:02:03");
    }

    #[test]
    fn plain_removes_terminal_styling_and_control_characters() {
        // A TUI-oriented setStatus line, folded into a tooltip, keeps its text.
        assert_eq!(
            plain("\x1b[39m\x1b[2mclaude\x1b[22;39m \x1b[38;5;5m3%\x1b[39m"),
            "claude 3%"
        );
        // A 24-bit color, its parts split by colons.
        assert_eq!(plain("\x1b[38:2::1:2:3m3%\x1b[m"), "3%");
        // What `tput sgr0` prints, its character set included.
        assert_eq!(plain("\x1b[1mok\x1b(B\x1b[m"), "ok");
        // A hyperlink (OSC 8) and a stray carriage return leave no trace.
        assert_eq!(plain("\x1b]8;;https://x\x07name\x1b]8;;\x07\r"), "name");
        // So does a device control string, payload included.
        assert_eq!(plain("\x1bPqdata\x1b\\ready\u{85}"), "ready");
        // A tab and a line break stay: they lay the text out.
        assert_eq!(plain("a\tb\nc\x1b[0m"), "a\tb\nc");
        // Text without styling is untouched.
        assert_eq!(plain("plain text"), "plain text");
    }

    #[test]
    fn first_line_marks_truncation() {
        assert_eq!(first_line("abcdef", 3), "abc…");
        assert_eq!(first_line("ab\ncd", 10), "ab …");
        assert_eq!(first_line("ab", 10), "ab");
    }
}
