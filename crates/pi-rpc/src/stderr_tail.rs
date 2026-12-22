//! What a stopped agent left behind that explains why it stopped: a bounded
//! tail of its stderr lines (few lines, capped line length).

use std::collections::VecDeque;

/// The most stderr lines kept; older lines fall off the front.
pub const MAX_LINES: usize = 12;

/// The longest stored line in characters, ellipsis included when cut.
pub const MAX_LINE_CHARS: usize = 240;

/// A bounded tail of an agent's stderr lines, oldest first.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct StderrTail {
    lines: VecDeque<String>,
}

impl StderrTail {
    pub fn new() -> Self {
        Self::default()
    }

    /// Records one stderr line: trailing `\r`/`\n` terminators are stripped,
    /// blank and whitespace-only lines are skipped, a line over
    /// [`MAX_LINE_CHARS`] is cut on a char boundary with a trailing `…`, and
    /// only the last [`MAX_LINES`] lines are kept.
    pub fn push(&mut self, line: &str) {
        let line = line.trim_end_matches(['\r', '\n']);
        if line.trim().is_empty() {
            return;
        }
        let line = if line.chars().count() > MAX_LINE_CHARS {
            let mut cut: String = line.chars().take(MAX_LINE_CHARS - 1).collect();
            cut.push('…');
            cut
        } else {
            line.to_string()
        };
        if self.lines.len() == MAX_LINES {
            self.lines.pop_front();
        }
        self.lines.push_back(line);
    }

    /// The kept lines, oldest first.
    pub fn lines(&self) -> Vec<String> {
        self.lines.iter().cloned().collect()
    }

    pub fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_only_the_last_twelve_lines_in_order() {
        let mut tail = StderrTail::new();
        for i in 1..=20 {
            tail.push(&format!("line {i}"));
        }
        let lines = tail.lines();
        assert_eq!(lines.len(), 12);
        assert_eq!(lines.first().unwrap(), "line 9");
        assert_eq!(lines.last().unwrap(), "line 20");
        assert_eq!(
            lines,
            (9..=20).map(|i| format!("line {i}")).collect::<Vec<_>>()
        );
    }

    #[test]
    fn a_long_line_is_cut_to_the_cap_with_an_ellipsis() {
        let mut tail = StderrTail::new();
        tail.push(&"a".repeat(1000));
        let lines = tail.lines();
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].chars().count(), 240);
        assert!(lines[0].ends_with('…'));
        assert!(lines[0].starts_with(&"a".repeat(239)));
    }

    #[test]
    fn a_long_multibyte_line_stays_valid_utf8_at_the_cut() {
        let mut tail = StderrTail::new();
        tail.push(&"é".repeat(1000));
        let lines = tail.lines();
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].chars().count(), 240);
        assert!(lines[0].ends_with('…'));
        assert_eq!(lines[0].chars().filter(|&c| c == 'é').count(), 239);

        let mut tail = StderrTail::new();
        tail.push(&"😀".repeat(1000));
        let lines = tail.lines();
        assert_eq!(lines[0].chars().count(), 240);
        assert!(lines[0].ends_with('…'));
        assert_eq!(lines[0].chars().filter(|&c| c == '😀').count(), 239);
    }

    #[test]
    fn blank_and_whitespace_only_lines_are_skipped() {
        let mut tail = StderrTail::new();
        tail.push("");
        tail.push("   ");
        tail.push("\t\t");
        tail.push("real error");
        tail.push(" \r");
        assert_eq!(tail.lines(), vec!["real error".to_string()]);
    }

    #[test]
    fn carriage_return_terminators_are_stripped() {
        let mut tail = StderrTail::new();
        tail.push("error one\r");
        tail.push("error two\r\n");
        assert_eq!(
            tail.lines(),
            vec!["error one".to_string(), "error two".to_string()]
        );
    }

    #[test]
    fn an_empty_tail_reports_empty() {
        let mut tail = StderrTail::new();
        assert!(tail.is_empty());
        assert!(tail.lines().is_empty());
        tail.push("");
        assert!(tail.is_empty());
        tail.push("boom");
        assert!(!tail.is_empty());
        assert_eq!(tail.lines(), vec!["boom".to_string()]);
    }
}
