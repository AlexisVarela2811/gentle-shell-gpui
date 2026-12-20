//! Compact dashboard inside the composer's existing context popover.
//! Keep the live context estimate separate from cumulative RPC totals.

use crate::shared::button::ActionButton;
use gpui_kit::assets::IconName;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Icon, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::shared::ui;
use gentle_core::session_stats::display_value;

/// A row the panel draws itself: its label, already in the interface language,
/// and its value.
type Row = (String, String);

/// A row of Pi's `get_session_stats`: the key of its name, and its value. The
/// key names the row in the interface language and finds its value; the words
/// it is drawn with are never matched against.
type Stat = (&'static str, String);

/// The panel's own text, read where a context is in hand: its callers draw it
/// inside the popover's body, which runs again on every frame without one.
pub(super) struct DetailsText {
    /// The card's heading, and the label of its first row.
    pub conversation: String,
    pub project: String,
    pub backend: String,
    pub model: String,
    pub reasoning_effort: String,
    /// The copy button's tooltip, before the row's label.
    pub copy: String,
    pub unavailable: String,
    pub none_reported: String,
    pub loading: String,
    /// The statistics block's three headings.
    pub totals: String,
    pub token_breakdown: String,
    pub message_breakdown: String,
    /// Each statistic's name in the interface language, by the key of its row.
    pub names: Vec<(&'static str, String)>,
    /// The mark the interface language groups a count's digits with.
    pub group_separator: String,
}

impl DetailsText {
    /// A statistic's name, in the interface language. A key with no name has
    /// nothing drawn for it, never the key itself.
    fn name(&self, key: &str) -> &str {
        self.names
            .iter()
            .find(|(name, _)| *name == key)
            .map(|(_, name)| name.as_str())
            .unwrap_or_default()
    }
}

/// Live usage is the primary figure, with the two supporting values beside it.
pub(super) fn context_metrics(
    rows: &[(&'static str, String, Option<String>); 3],
    color: Hsla,
) -> Div {
    let metric = |index: usize, prominent: bool| {
        let (id, label, value) = &rows[index];
        let value = value.clone();
        let selector = value
            .as_ref()
            .map(|value| format!("context-ring-{id}-{value}"));
        v_flex()
            .flex_1()
            .min_w_0()
            .gap_0p5()
            .child(ui::section_label(label.clone()))
            .child(
                div()
                    .when_some(selector, |d, selector| {
                        d.debug_selector(move || selector.clone())
                    })
                    .font_family(ui::mono())
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(ui::code_rems(if prominent { 23. } else { 15. }))
                    .text_color(if prominent && value.is_some() {
                        color
                    } else if value.is_some() {
                        ui::fg()
                    } else {
                        ui::muted()
                    })
                    .child(value.unwrap_or_else(|| "—".into())),
            )
    };
    h_flex()
        .w_full()
        .gap_3()
        .items_center()
        .child(metric(2, true))
        .child(metric(0, false))
        .child(metric(1, false))
}

fn value_for<'a>(rows: &'a [Stat], key: &str) -> Option<&'a str> {
    rows.iter()
        .find(|(row, _)| *row == key)
        .map(|(_, value)| value.as_str())
}

fn metric_tile(key: &str, label: &str, value: &str, color: Hsla) -> Div {
    let selector = format!("context-session-detail-{key}-{value}");
    ui::card()
        .flex_1()
        .min_w_0()
        .gap_1()
        .px_2()
        .py_2()
        .child(ui::section_label(label))
        .child(
            div()
                .debug_selector(move || selector.clone())
                .font_family(ui::mono())
                .font_weight(FontWeight::SEMIBOLD)
                .text_size(ui::code_rems(17.))
                .text_color(color)
                .whitespace_normal()
                .child(value.to_owned()),
        )
}

/// The name and value of each statistic `keys` asks for, when Pi reported it.
fn reported<'a>(
    rows: &'a [Stat],
    texts: &'a DetailsText,
    keys: &[&'static str],
) -> Vec<(&'static str, &'a str, &'a str)> {
    keys.iter()
        .filter_map(|&key| value_for(rows, key).map(|value| (key, texts.name(key), value)))
        .collect()
}

/// Pair related metrics rather than laying every number out vertically.
/// An unreported value stays absent, including from partial responses.
fn metrics(rows: &[Stat], texts: &DetailsText, keys: &[&'static str]) -> Div {
    let values = reported(rows, texts, keys);
    v_flex().gap_1p5().children(values.chunks(2).map(|pair| {
        let mut line = h_flex().w_full().gap_1p5().items_start();
        for &(key, label, value) in pair {
            let color = if key == "session.details.reported_cost" {
                ui::champagne()
            } else {
                ui::fg()
            };
            let value = display_value(key, value, &texts.group_separator);
            line = line.child(metric_tile(key, label, &value, color));
        }
        if pair.len() == 1 {
            line = line.child(div().flex_1().min_w_0());
        }
        line
    }))
}

fn breakdown(
    rows: &[Stat],
    texts: &DetailsText,
    title: &str,
    keys: &[&'static str],
) -> Option<Div> {
    let values = reported(rows, texts, keys);
    if values.is_empty() {
        return None;
    }
    let cell = |key: &str, label: &str, value: &str| {
        let selector = format!("context-session-detail-{key}-{value}");
        v_flex()
            .flex_1()
            .min_w_0()
            .gap_0p5()
            .child(
                div()
                    .text_xs()
                    .text_color(ui::muted())
                    .child(label.to_owned()),
            )
            .child(
                div()
                    .debug_selector(move || selector.clone())
                    .font_family(ui::mono())
                    .text_size(ui::code_rems(12.))
                    .text_color(ui::fg())
                    .child(value.to_owned()),
            )
    };
    Some(
        v_flex().gap_1p5().child(ui::section_label(title)).child(
            ui::well_box()
                .p_2()
                .gap_2()
                .children(values.chunks(2).map(|pair| {
                    let mut line = h_flex().w_full().gap_2();
                    for &(key, label, value) in pair {
                        let value = display_value(key, value, &texts.group_separator);
                        line = line.child(cell(key, label, &value));
                    }
                    if pair.len() == 1 {
                        line = line.child(div().flex_1().min_w_0());
                    }
                    line
                })),
        ),
    )
}

/// Long paths and identifiers don't determine the card width; the tooltip
/// and copy button retain access to the complete value.
fn metadata_row(label: &str, value: &str, copy: &str) -> Div {
    let selector = format!("context-session-detail-{label}-{value}");
    let full = value.to_owned();
    let copied = full.clone();
    h_flex()
        .w_full()
        .min_w_0()
        .gap_2()
        .items_center()
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap_0p5()
                .child(
                    div()
                        .text_xs()
                        .text_color(ui::muted())
                        .child(label.to_owned()),
                )
                .child(
                    div()
                        .id(SharedString::from(format!("session-metadata-{label}")))
                        .debug_selector(move || selector.clone())
                        .min_w_0()
                        .truncate()
                        .text_sm()
                        .text_color(ui::fg())
                        .tooltip(move |window, cx| Tooltip::new(full.clone()).build(window, cx))
                        .child(value.to_owned()),
                ),
        )
        .child(
            ActionButton::new(SharedString::from(format!("session-copy-{label}")))
                .ghost()
                .xsmall()
                .icon(Icon::new(IconName::Copy))
                .tooltip(format!("{copy} {label}"))
                .on_click(move |_, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(copied.clone()));
                }),
        )
}

pub(super) fn render_session_details(
    details: &[Row],
    stats: Option<&[Stat]>,
    failed: bool,
    texts: &DetailsText,
) -> AnyElement {
    let values = stats.unwrap_or_default();
    let mut body = v_flex()
        .debug_selector(|| "context-session-details".into())
        .min_w_0()
        .gap_3();
    if let Some(values) = stats.filter(|values| !values.is_empty()) {
        body = body
            .child(ui::section_label(texts.totals.clone()))
            .child(metrics(
                values,
                texts,
                &[
                    "session.details.total_tokens",
                    "session.details.reported_cost",
                    "session.details.total_messages",
                    "session.details.tool_calls",
                ],
            ))
            .children(breakdown(
                values,
                texts,
                &texts.token_breakdown,
                &[
                    "session.details.input_tokens",
                    "session.details.output_tokens",
                    "session.details.cache_read",
                    "session.details.cache_write",
                ],
            ))
            .children(breakdown(
                values,
                texts,
                &texts.message_breakdown,
                &[
                    "session.details.user_messages",
                    "session.details.assistant_messages",
                    "session.details.tool_results",
                ],
            ));
    } else {
        let message = if failed {
            &texts.unavailable
        } else if stats.is_some() {
            &texts.none_reported
        } else {
            &texts.loading
        };
        body = body.child(
            div()
                .text_xs()
                .text_color(ui::muted())
                .child(message.clone()),
        );
    }
    body.child(
        v_flex()
            .gap_1p5()
            .child(ui::section_label(texts.conversation.clone()))
            .child(
                ui::card()
                    .p_2()
                    .gap_2()
                    .children(
                        details
                            .iter()
                            .map(|(label, value)| metadata_row(label, value, &texts.copy)),
                    )
                    .children(
                        ["session.details.session_id", "session.details.session_file"]
                            .into_iter()
                            .filter_map(|key| {
                                value_for(values, key)
                                    .map(|value| metadata_row(texts.name(key), value, &texts.copy))
                            }),
                    ),
            ),
    )
    .into_any_element()
}
