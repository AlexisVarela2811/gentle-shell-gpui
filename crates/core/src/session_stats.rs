//! Pi's get_session_stats response, scoped to a single conversation.
//! Missing fields stay unknown rather than being represented as zero.
//! Context usage is shown separately by the existing live context meter.
//!
//! A row is its key and its value: the key names the row in `locales/*.json`
//! (`language::text`) and the panel finds the value by it, so a row is never
//! matched by the words it is drawn with.

use crate::digits::group_digits;
use serde_json::Value;

pub fn rows(data: &Value) -> Vec<(&'static str, String)> {
    let mut rows = Vec::new();
    for (key, value) in [
        ("session.details.session_id", &data["sessionId"]),
        ("session.details.session_file", &data["sessionFile"]),
    ] {
        if let Some(value) = value.as_str().filter(|value| !value.is_empty()) {
            rows.push((key, value.to_owned()));
        }
    }
    for (key, value) in [
        ("session.details.user_messages", &data["userMessages"]),
        (
            "session.details.assistant_messages",
            &data["assistantMessages"],
        ),
        ("session.details.tool_calls", &data["toolCalls"]),
        ("session.details.tool_results", &data["toolResults"]),
        ("session.details.total_messages", &data["totalMessages"]),
        ("session.details.input_tokens", &data["tokens"]["input"]),
        ("session.details.output_tokens", &data["tokens"]["output"]),
        ("session.details.cache_read", &data["tokens"]["cacheRead"]),
        ("session.details.cache_write", &data["tokens"]["cacheWrite"]),
        ("session.details.total_tokens", &data["tokens"]["total"]),
    ] {
        if let Some(value) = value.as_u64() {
            rows.push((key, value.to_string()));
        }
    }
    if let Some(value) = data["cost"].as_f64() {
        rows.push(("session.details.reported_cost", format!("${value:.4}")));
    }
    rows
}

/// The rows whose value is a count of messages, calls or tokens.
const COUNTS: [&str; 10] = [
    "session.details.user_messages",
    "session.details.assistant_messages",
    "session.details.tool_calls",
    "session.details.tool_results",
    "session.details.total_messages",
    "session.details.input_tokens",
    "session.details.output_tokens",
    "session.details.cache_read",
    "session.details.cache_write",
    "session.details.total_tokens",
];

const COST: &str = "session.details.reported_cost";

/// A statistic's value as the panel draws it. A count, and the whole part of
/// the cost, have their digits grouped in threes with `separator`, the mark
/// the interface language groups digits with
/// (`session.details.digit_group_separator`), so a long total reads at a
/// glance; the cost keeps its decimals and the identifiers are drawn exactly
/// as reported. Only the drawing changes: the row keeps the value Pi reported.
pub fn display_value(key: &str, value: &str, separator: &str) -> String {
    if COUNTS.contains(&key) {
        return group_digits(value, separator);
    }
    if key == COST
        && let Some(amount) = value.strip_prefix('$')
    {
        let (whole, decimals) = amount.split_at(amount.find('.').unwrap_or(amount.len()));
        return format!("${}{decimals}", group_digits(whole, separator));
    }
    value.to_owned()
}

#[cfg(test)]
mod tests {
    use super::{display_value, rows};
    use serde_json::json;

    /// A long count is read at a glance only with its digits grouped, in the
    /// mark the interface language groups them with.
    #[test]
    fn groups_the_digits_of_a_count_with_the_language_mark() {
        assert_eq!(
            display_value("session.details.total_tokens", "49501383", ","),
            "49,501,383"
        );
        assert_eq!(
            display_value("session.details.total_tokens", "49501383", "\u{A0}"),
            "49\u{A0}501\u{A0}383"
        );
        assert_eq!(
            display_value("session.details.input_tokens", "1000", ","),
            "1,000"
        );
        assert_eq!(
            display_value("session.details.total_messages", "463", ","),
            "463"
        );
        assert_eq!(display_value("session.details.tool_calls", "0", ","), "0");
    }

    /// The cost groups only its whole part and keeps its four decimals, so a
    /// large amount reads at a glance and a small one is drawn as reported.
    #[test]
    fn groups_the_whole_part_of_the_cost() {
        let key = "session.details.reported_cost";
        assert_eq!(display_value(key, "$1234567.8901", ","), "$1,234,567.8901");
        assert_eq!(
            display_value(key, "$1234.5678", "\u{A0}"),
            "$1\u{A0}234.5678"
        );
        assert_eq!(display_value(key, "$1000.0000", ","), "$1,000.0000");
        assert_eq!(display_value(key, "$999.9999", ","), "$999.9999");
        assert_eq!(display_value(key, "$23.1272", ","), "$23.1272");
        assert_eq!(display_value(key, "$0.0000", ","), "$0.0000");
    }

    /// An identifier is drawn exactly as Pi reported it, digits and all.
    #[test]
    fn draws_identifiers_as_reported() {
        assert_eq!(
            display_value("session.details.session_id", "1234567", ","),
            "1234567"
        );
    }

    /// Every count row the panel draws is grouped, so no count in the card is
    /// left raw beside a grouped one.
    #[test]
    fn groups_every_count_row() {
        for (key, value) in rows(&json!({
            "userMessages": 1000, "assistantMessages": 1000, "toolCalls": 1000,
            "toolResults": 1000, "totalMessages": 1000, "tokens": {"input": 1000,
                "output": 1000, "cacheRead": 1000, "cacheWrite": 1000, "total": 1000}
        })) {
            assert_eq!(display_value(key, &value, ","), "1,000", "{key}");
        }
    }

    #[test]
    fn distinguishes_missing_statistics_from_zero() {
        assert_eq!(
            rows(&json!({"userMessages": 0, "tokens": {"output": 42},
                "contextUsage": {"tokens": null, "percent": null}, "cost": 0})),
            vec![
                ("session.details.user_messages", "0".to_owned()),
                ("session.details.output_tokens", "42".to_owned()),
                ("session.details.reported_cost", "$0.0000".to_owned()),
            ]
        );
        assert!(rows(&json!({})).is_empty());
    }

    #[test]
    fn uses_reported_total_without_duplicating_live_context() {
        assert_eq!(
            rows(&json!({"tokens": {"total": 1000},
                "contextUsage": {"tokens": 50, "contextWindow": 200, "percent": 25}})),
            vec![("session.details.total_tokens", "1000".to_owned())]
        );
    }

    /// The keys are the contract with the panel, which asks for each one by
    /// name to find its value.
    #[test]
    fn every_row_key_is_a_key_the_panel_asks_for() {
        let rows = rows(&json!({
            "sessionId": "s", "sessionFile": "/tmp/s", "userMessages": 1,
            "assistantMessages": 1, "toolCalls": 1, "toolResults": 1,
            "totalMessages": 1, "tokens": {"input": 1, "output": 1, "cacheRead": 1,
                "cacheWrite": 1, "total": 1}, "cost": 0
        }));
        assert_eq!(
            rows.iter().map(|(key, _)| *key).collect::<Vec<_>>(),
            [
                "session.details.session_id",
                "session.details.session_file",
                "session.details.user_messages",
                "session.details.assistant_messages",
                "session.details.tool_calls",
                "session.details.tool_results",
                "session.details.total_messages",
                "session.details.input_tokens",
                "session.details.output_tokens",
                "session.details.cache_read",
                "session.details.cache_write",
                "session.details.total_tokens",
                "session.details.reported_cost",
            ]
        );
    }

    /// A row's key is what the panel draws, so every key names a text the
    /// interface ships, in every language, instead of showing as a key.
    #[test]
    fn every_row_key_names_a_text_instead_of_showing_as_a_key() {
        let catalog = crate::locale::Catalog::builtin();
        for language in crate::locale::LANGUAGES {
            for (key, _) in rows(&json!({
                "sessionId": "s", "sessionFile": "/tmp/s", "userMessages": 1,
                "assistantMessages": 1, "toolCalls": 1, "toolResults": 1,
                "totalMessages": 1, "tokens": {"input": 1, "output": 1, "cacheRead": 1,
                    "cacheWrite": 1, "total": 1}, "cost": 0
            })) {
                assert_ne!(catalog.text(language.code(), key), key);
            }
        }
    }
}
