//! Space allocation for adaptive headers, in logical units at 100% UI size.

/// Allocate optional content only after reserving essential actions, padding
/// and a usable primary label. Each caller supplies its own measured costs.
pub struct HeaderBudget {
    remaining: f32,
}

impl HeaderBudget {
    pub fn new(width: f32, reserved: f32) -> Self {
        Self {
            remaining: (width - reserved).max(0.),
        }
    }

    /// Claim an optional item and its gap, in descending priority order.
    /// A rejected item does not consume space.
    pub fn take(&mut self, cost: f32) -> bool {
        if cost.is_finite() && cost >= 0. && cost <= self.remaining {
            self.remaining -= cost;
            true
        } else {
            false
        }
    }
}

/// Whether a title and its fixed action group can share a row. Otherwise
/// the actions need their own row, not a clipped or scaled-down button.
pub fn needs_action_row(width: f32, reserved: f32, minimum_title: f32) -> bool {
    width < reserved + minimum_title
}

/// Estimated advance of one character of a short interface label (px at
/// 100 %); generous enough for wider fallback faces such as DejaVu Sans.
const LABEL_CHAR: f32 = 7.;

/// The width a box needs to keep `label` on one line: the label's estimated
/// width plus the box's horizontal `padding`.
pub fn label_width(label: &str, padding: f32) -> f32 {
    label.chars().count() as f32 * LABEL_CHAR + padding
}

/// Estimated advance of one character of a stat's monospaced value
/// (`ui::code_rems(14.)`, a little over 0.6 em), in px at 100 % interface size
/// and the default code size.
const STAT_VALUE_CHAR: f32 = 8.5;

/// The narrowest content width a stat row gets in the agent detail pane: the
/// pane's 240 px minimum less its 40 px of padding, in px at 100 %.
pub const STAT_ROW_MIN: f32 = 200.;

/// The width a stat card needs to show both `label` and `value` on one line:
/// the wider of the two estimates plus the box's horizontal `padding` and its
/// borders, capped at the narrowest row the pane gives it, so a value longer
/// than that truncates inside the pane instead of widening the card past it.
/// `code_scale` is the chosen code size over the default (`ui::code_scale`),
/// which scales the monospaced value and not the label.
pub fn stat_width(label: &str, value: &str, padding: f32, code_scale: f32) -> f32 {
    let value = value.chars().count() as f32 * STAT_VALUE_CHAR * code_scale + padding;
    label_width(label, padding).max(value).min(STAT_ROW_MIN)
}

#[cfg(test)]
mod tests {
    use super::{
        HeaderBudget, STAT_ROW_MIN, STAT_VALUE_CHAR, label_width, needs_action_row, stat_width,
    };
    use crate::locale::Catalog;

    #[test]
    fn optional_content_never_uses_the_reserved_space() {
        let mut budget = HeaderBudget::new(320., 220.);
        assert!(!budget.take(120.));
        assert!(budget.take(60.));
        assert!(budget.take(40.));
        assert!(!budget.take(1.));
    }

    #[test]
    fn narrow_headers_omit_optional_items_and_stack_actions() {
        let mut budget = HeaderBudget::new(150., 180.);
        assert!(!budget.take(1.));
        assert!(needs_action_row(150., 180., 48.));
        assert!(needs_action_row(227., 180., 48.));
        assert!(!needs_action_row(228., 180., 48.));
        assert!(!needs_action_row(320., 180., 48.));
    }

    #[test]
    fn a_wider_header_restores_optional_content_in_priority_order() {
        let visible = |width| {
            let mut budget = HeaderBudget::new(width, 200.);
            [budget.take(80.), budget.take(40.), budget.take(30.)]
        };
        assert_eq!(visible(200.), [false, false, false]);
        assert_eq!(visible(280.), [true, false, false]);
        assert_eq!(visible(350.), [true, true, true]);
    }

    #[test]
    fn agent_stat_cards_share_one_row_in_english_and_wrap_longer_translations() {
        // The agent detail pane's narrowest content (240 px pane, less its
        // padding); cards have 24 px of padding and 8 px between them.
        let catalog = Catalog::builtin();
        let row = |language: &str| {
            let cards = [
                "session.agents.column.time",
                "session.agents.column.turns",
                "session.agents.column.tools",
            ]
            .map(|key| label_width(&catalog.text(language, key).to_uppercase(), 24.));
            cards.iter().sum::<f32>() + 2. * 8.
        };
        assert!(row("en") <= 200.);
        assert!(row("es") > 200.);
    }

    #[test]
    fn a_stat_card_keeps_its_value_whole_and_caps_at_the_narrowest_row() {
        let char = STAT_VALUE_CHAR;
        // A duration is longer than its label: the card's minimum follows the
        // value, so the detail panel reads "2m18s" instead of "2m1…".
        let time = stat_width("TIME", "2m18s", 26., 1.);
        assert!(
            time >= 5. * char + 26. - 0.01,
            "the whole duration fits: {time}"
        );
        assert!(time > label_width("TIME", 26.));
        // A value shorter than its label leaves the minimum where it was.
        assert_eq!(stat_width("TURNS", "3", 26., 1.), label_width("TURNS", 26.));
        // A bigger code size scales the value, not the label.
        assert!(stat_width("TIME", "2m18s", 26., 2.) >= 5. * char * 2. + 26. - 0.01);
        // A model id longer than the narrowest row is capped there: it
        // truncates inside the pane instead of widening the card past it.
        let long = "anthropic/claude-sonnet-4-5-20250929-openrouter";
        assert_eq!(stat_width("MODEL", long, 26., 1.), STAT_ROW_MIN);
        assert_eq!(stat_width("TIME", "2m18s", 26., 8.), STAT_ROW_MIN);
        // A model id that fits the narrowest row keeps the room it needs.
        assert!(stat_width("MODEL", "claude-sonnet-4", 26., 1.) > label_width("MODEL", 26.));
    }
}
