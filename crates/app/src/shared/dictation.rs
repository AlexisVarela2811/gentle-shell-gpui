//! The text a dictation is still writing in an input: each partial replaces
//! the one before, until the final text takes its place or it is removed.
//! What the user writes around it, or in it, is never touched.

use gentle_core::attachments;
use gpui_kit::component::input::TextareaState;
use gpui_kit::*;

/// The region of an input that voice owns, if any.
#[derive(Debug, Default)]
pub struct Provisional(Option<Region>);

/// In UTF-8 byte offsets.
#[derive(Debug, Default)]
struct Region {
    start: usize,
    /// Exactly what it holds, with the spaces voice put around it.
    text: String,
    /// The whole input as last seen, to tell where the user edited it.
    seen: SharedString,
    /// Words of the recognized text so far.
    words: usize,
    /// How many of those words the user edited: they are theirs now, so
    /// voice only adds what was said after them.
    taken: usize,
}

impl Region {
    /// Follow a user edit: outside the region it only moves it; inside, its
    /// text becomes the user's and what is said next goes after it.
    fn follow(&mut self, value: SharedString, cursor: usize) {
        if value == self.seen {
            return;
        }
        let end = self.start + self.text.len();
        let from_region = &self.seen[self.start..];
        let after = &self.seen[end..];
        let edited_before = value.ends_with(from_region);
        let edited_after = value.starts_with(&self.seen[..end]);
        // Typing a copy of the region next to it looks like both: the caret
        // tells which side it went to. An empty region follows what is typed.
        let moved = value.len().saturating_sub(from_region.len());
        if edited_before && (!edited_after || self.text.is_empty() || cursor <= moved) {
            self.start = moved;
        } else if !edited_after {
            self.start = if value.ends_with(after) {
                value.len() - after.len()
            } else {
                cursor
            };
            self.text.clear();
            self.taken = self.taken.max(self.words);
        }
        self.seen = value;
    }

    /// `text` as it goes in the region: without the words the user took, and
    /// spaced from the words around it.
    fn spaced(&self, text: &str) -> String {
        let mut written = after_words(text, self.taken).to_string();
        let Some(first) = written.chars().next() else {
            return written;
        };
        let (before, rest) = self.seen.split_at(self.start);
        let joins = first.is_whitespace() || ",.;:!?…)".contains(first);
        if !joins && attachments::needs_lead(before.chars().next_back()) {
            written.insert(0, ' ');
        }
        let after = rest[self.text.len()..].chars().next();
        if after.is_some_and(char::is_alphanumeric) {
            written.push(' ');
        }
        written
    }

    /// Put `text` in the region, keeping the user's selection: a caret at the
    /// region's end follows it, one elsewhere stays on its text.
    fn replace(
        &mut self,
        input: &Entity<TextareaState>,
        text: String,
        window: &mut Window,
        cx: &mut App,
    ) {
        if text == self.text {
            return;
        }
        let (start, end) = (self.start, self.start + self.text.len());
        let new_end = start + text.len();
        let moved = |at: usize| {
            if at >= end {
                at - end + new_end
            } else {
                at.min(new_end)
            }
        };
        input.update(cx, |state, cx| {
            let selection = state.selected_range();
            let reversed = state.is_selection_reversed();
            state.set_selected_range(start..end, cx);
            state.replace(text.clone(), window, cx);
            state.set_selected_range_with_direction(
                moved(selection.start)..moved(selection.end),
                reversed,
                cx,
            );
        });
        self.text = text;
        self.seen = input.read(cx).value();
    }
}

impl Provisional {
    /// Voice owns nothing.
    pub fn is_none(&self) -> bool {
        self.0.is_none()
    }

    /// Voice owns nothing any more: the text it wrote stays, as the user's.
    pub fn detach(&mut self) {
        self.0 = None;
    }

    /// What `input` has without the region: the user's own text.
    pub fn without(&self, input: &Entity<TextareaState>, cx: &App) -> String {
        let mut text = input.read(cx).value().to_string();
        if let Some(region) = &self.0 {
            let range = region.start..region.start + region.text.len();
            if text.get(range.clone()) == Some(region.text.as_str()) {
                text.replace_range(range, "");
            }
        }
        text
    }

    /// `input` changed: keep the region where the user's edit left it.
    pub fn check(&mut self, input: &Entity<TextareaState>, cx: &App) {
        if let Some(region) = &mut self.0 {
            let input = input.read(cx);
            region.follow(input.value(), input.cursor());
        }
    }

    /// Write the text recognized so far: the first starts the region at the
    /// cursor, each later one takes its place. Not while an input method is
    /// composing, whose text a write would replace: the next one has it all.
    pub fn write(
        &mut self,
        input: &Entity<TextareaState>,
        text: String,
        window: &mut Window,
        cx: &mut App,
    ) {
        if !input.read(cx).is_composing() {
            self.put(input, &text, window, cx);
        }
    }

    /// Put the final `text` in the region, else at the cursor: it is the
    /// user's from here on.
    pub fn confirm(
        &mut self,
        input: &Entity<TextareaState>,
        text: String,
        window: &mut Window,
        cx: &mut App,
    ) {
        end_composition(input, window, cx);
        self.put(input, &text, window, cx);
        self.detach();
    }

    /// Take the region out of `input`, leaving every other byte as it was,
    /// what the user edited included, and whether there was one.
    pub fn remove(
        &mut self,
        input: &Entity<TextareaState>,
        window: &mut Window,
        cx: &mut App,
    ) -> bool {
        if self.is_none() {
            return false;
        }
        end_composition(input, window, cx);
        self.check(input, cx);
        if let Some(mut region) = self.0.take() {
            region.replace(input, String::new(), window, cx);
        }
        true
    }

    fn put(
        &mut self,
        input: &Entity<TextareaState>,
        text: &str,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.check(input, cx);
        let region = self.0.get_or_insert_with(|| {
            input.update(cx, |state, cx| {
                // Dictation goes after a selection, never into it.
                let start = state.cursor();
                state.set_selected_range(start..start, cx);
                Region {
                    start,
                    seen: state.value(),
                    ..Default::default()
                }
            })
        });
        region.words = text.split_whitespace().count();
        let written = region.spaced(text);
        region.replace(input, written, window, cx);
    }
}

/// Keep what an input method is composing as the user's text, for a write
/// that can't wait.
fn end_composition(input: &Entity<TextareaState>, window: &mut Window, cx: &mut App) {
    input.update(cx, |state, cx| {
        if state.is_composing() {
            state.unmark_text(window, cx);
        }
    });
}

/// `text` without its first `count` words.
fn after_words(text: &str, count: usize) -> &str {
    (0..count).fold(text, |rest, _| {
        let rest = rest.trim_start();
        rest.find(char::is_whitespace)
            .map_or("", |end| rest[end..].trim_start())
    })
}
