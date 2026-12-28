//! Our overlay on the instructions gentle-ai generates: replaces the body of
//! whole `<!-- gentle-ai:NAME -->` ... `<!-- /gentle-ai:NAME -->` blocks.

use std::fmt;
use std::ops::Range;
use std::sync::LazyLock;

use regex::Regex;

static MARKER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new("<!-- (/?)gentle-ai:(.*?) -->").expect("valid marker regex"));

/// Why the overlay can't be applied. Each one names the block.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OverlayError {
    Missing(String),
    Duplicated(String),
    /// A marker without its pair, or a block that overlaps another one.
    Unbalanced(String),
}

impl fmt::Display for OverlayError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Missing(name) => write!(f, "gentle-ai block \"{name}\" is missing"),
            Self::Duplicated(name) => {
                write!(f, "gentle-ai block \"{name}\" is there more than once")
            }
            Self::Unbalanced(name) => write!(
                f,
                "gentle-ai block \"{name}\" is unbalanced or overlaps another block"
            ),
        }
    }
}

impl std::error::Error for OverlayError {}

/// Replaces the body of each named block, on its own lines between the markers
/// as gentle-ai writes it. Every block must be there exactly once: unlike
/// gentle-ai, a missing one is an error and is never appended.
pub fn replace_blocks(text: &str, blocks: &[(&str, &str)]) -> Result<String, OverlayError> {
    let mut found = blocks
        .iter()
        .map(|&(name, body)| Ok((body_range(text, name)?, name, body)))
        .collect::<Result<Vec<_>, _>>()?;
    found.sort_by_key(|(range, ..)| range.start);

    let mut out = String::with_capacity(text.len());
    let mut copied = 0;
    for (range, name, body) in found {
        // Starts inside the previous block, so it was replaced with it.
        if range.start <= copied {
            return Err(OverlayError::Unbalanced(name.into()));
        }
        out.push_str(&text[copied..range.start]);
        out.push('\n');
        out.push_str(body);
        if !body.ends_with('\n') {
            out.push('\n');
        }
        copied = range.end;
    }
    out.push_str(&text[copied..]);
    Ok(out)
}

/// Where the block's body is, from the end of its opening marker to the start
/// of its closing one.
fn body_range(text: &str, name: &str) -> Result<Range<usize>, OverlayError> {
    let open = format!("<!-- gentle-ai:{name} -->");
    let close = format!("<!-- /gentle-ai:{name} -->");
    let opens: Vec<_> = text.match_indices(&open).map(|(at, _)| at).collect();
    let closes: Vec<_> = text.match_indices(&close).map(|(at, _)| at).collect();
    match (opens.as_slice(), closes.as_slice()) {
        ([], []) => Err(OverlayError::Missing(name.into())),
        (&[start], &[end]) if start < end => {
            let body = start + open.len()..end;
            if is_balanced(&text[body.clone()]) {
                Ok(body)
            } else {
                Err(OverlayError::Unbalanced(name.into()))
            }
        }
        (opens, closes) if opens.len() == closes.len() && opens.len() > 1 => {
            Err(OverlayError::Duplicated(name.into()))
        }
        _ => Err(OverlayError::Unbalanced(name.into())),
    }
}

/// Whether every marker in the text pairs up inside it. One that doesn't
/// belongs to a block crossed with this one.
fn is_balanced(text: &str) -> bool {
    let mut open = Vec::new();
    for marker in MARKER.captures_iter(text) {
        let name = marker.get(2).map(|name| name.as_str());
        if marker[1].is_empty() {
            open.push(name);
        } else if open.pop() != Some(name) {
            return false;
        }
    }
    open.is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unbalanced(name: &str) -> Result<String, OverlayError> {
        Err(OverlayError::Unbalanced(name.into()))
    }

    #[test]
    fn replaces_whole_bodies_and_keeps_the_markers() {
        let text = "top\n<!-- gentle-ai:persona -->\nold\nlines\n<!-- /gentle-ai:persona -->\nmid\n\
                    <!-- gentle-ai:engram -->\nkept\n<!-- /gentle-ai:engram -->\n\
                    <!-- gentle-ai:skills -->\nold\n<!-- /gentle-ai:skills -->\nend";
        // Given in another order than the text's, with and without a final newline.
        assert_eq!(
            replace_blocks(text, &[("skills", "S\n"), ("persona", "P1\nP2")]).unwrap(),
            "top\n<!-- gentle-ai:persona -->\nP1\nP2\n<!-- /gentle-ai:persona -->\nmid\n\
             <!-- gentle-ai:engram -->\nkept\n<!-- /gentle-ai:engram -->\n\
             <!-- gentle-ai:skills -->\nS\n<!-- /gentle-ai:skills -->\nend"
        );
    }

    #[test]
    fn leaves_every_byte_outside_the_blocks_as_it_was() {
        let before = "\u{feff}# Título\r\n\r\n  trailing  \r\nlone\n";
        let after = "\r\n\r\n\r\n<!-- gentle-ai:b -->\r\nx\r\n<!-- /gentle-ai:b -->\r\nfin \t";
        let text = format!("{before}<!-- gentle-ai:a -->\r\nold\r\n<!-- /gentle-ai:a -->{after}");
        assert_eq!(
            replace_blocks(&text, &[("a", "new\r\n")]).unwrap(),
            format!("{before}<!-- gentle-ai:a -->\nnew\r\n<!-- /gentle-ai:a -->{after}")
        );
    }

    #[test]
    fn a_missing_block_fails_instead_of_being_appended() {
        // One good block doesn't let a partial text out, and a longer name isn't a match.
        let text = "<!-- gentle-ai:a -->\nx\n<!-- /gentle-ai:a -->\n\
                    <!-- gentle-ai:persona-extra -->\nx\n<!-- /gentle-ai:persona-extra -->\n";
        assert_eq!(
            replace_blocks(text, &[("a", "new"), ("persona", "new")]),
            Err(OverlayError::Missing("persona".into()))
        );
    }

    #[test]
    fn a_duplicated_block_fails() {
        let block = "<!-- gentle-ai:a -->\nx\n<!-- /gentle-ai:a -->\n";
        assert_eq!(
            replace_blocks(&block.repeat(2), &[("a", "new")]),
            Err(OverlayError::Duplicated("a".into()))
        );
    }

    #[test]
    fn an_unbalanced_block_fails() {
        let (open_a, close_a) = ("<!-- gentle-ai:a -->", "<!-- /gentle-ai:a -->");
        let (open_b, close_b) = ("<!-- gentle-ai:b -->", "<!-- /gentle-ai:b -->");
        for text in [
            format!("{open_a}\nx\n"),
            format!("x\n{close_a}\n"),
            format!("{close_a}\nx\n{open_a}\n"),
            format!("{open_a}\n{open_a}\nx\n{close_a}\n"),
            // Crossed with a block that isn't replaced, from either side.
            format!("{open_a}\n{open_b}\n{close_a}\n{close_b}\n"),
            format!("{open_b}\n{open_a}\n{close_b}\n{close_a}\n"),
        ] {
            assert_eq!(
                replace_blocks(&text, &[("a", "new")]),
                unbalanced("a"),
                "{text}"
            );
        }
    }

    #[test]
    fn replacing_overlapping_blocks_fails() {
        let text = "<!-- gentle-ai:a -->\n<!-- gentle-ai:b -->\nx\n<!-- /gentle-ai:b -->\n\
                    <!-- /gentle-ai:a -->\n";
        assert_eq!(
            replace_blocks(text, &[("a", "A"), ("b", "B")]),
            unbalanced("b")
        );
        // The same block asked for twice, also when it is empty.
        for text in [text, "<!-- gentle-ai:b --><!-- /gentle-ai:b -->"] {
            assert_eq!(
                replace_blocks(text, &[("b", "1"), ("b", "2")]),
                unbalanced("b")
            );
        }
    }

    #[test]
    fn errors_name_the_block() {
        for error in [
            OverlayError::Missing("persona".into()),
            OverlayError::Duplicated("persona".into()),
            OverlayError::Unbalanced("persona".into()),
        ] {
            assert!(error.to_string().contains("\"persona\""), "{error}");
        }
    }
}
