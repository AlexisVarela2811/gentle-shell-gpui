//! The text a dictation is still writing in an input: each partial replaces
//! the one before, until the final text takes its place or it is removed.
//! What the user writes around it, or in it, is never touched.

use std::ops::Range;

use gpui_kit::component::input::TextareaState;
use gpui_kit::*;

/// The region of an input that voice owns, if any.
#[derive(Debug, Default)]
pub struct Provisional(Option<Region>);

/// In UTF-8 byte offsets: where the live partial starts, and the exact text
/// last written. A user edit inside it detaches it, never clobbered.
#[derive(Debug)]
struct Region {
    start: usize,
    text: String,
}

impl Region {
    /// Where it is, while `input` still holds there the text voice wrote.
    fn range(&self, input: &Entity<TextareaState>, cx: &App) -> Option<Range<usize>> {
        let range = self.start..self.start + self.text.len();
        let value = input.read(cx).value();
        (value.get(range.clone()) == Some(self.text.as_str())).then_some(range)
    }
}

impl Provisional {
    /// Voice owns nothing, also after a user edit inside the region.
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
        if let Some(range) = self.0.as_ref().and_then(|region| region.range(input, cx)) {
            text.replace_range(range, "");
        }
        text
    }

    /// `input` changed: a region that no longer holds exactly what voice
    /// wrote (a user edit inside it, or before it shifting it) is detached.
    pub fn check(&mut self, input: &Entity<TextareaState>, cx: &App) {
        self.0.take_if(|region| region.range(input, cx).is_none());
    }

    /// Voice owns nothing any more: where its text is, for what takes its
    /// place.
    pub fn take(&mut self, input: &Entity<TextareaState>, cx: &App) -> Option<Range<usize>> {
        self.0.take()?.range(input, cx)
    }

    /// Write a live partial: the first at the cursor, each later one over the
    /// region. After a user edit inside it, at the cursor again.
    pub fn write(
        &mut self,
        input: &Entity<TextareaState>,
        text: String,
        window: &mut Window,
        cx: &mut App,
    ) {
        let range = self.take(input, cx);
        let start = range
            .as_ref()
            .map_or(input.read(cx).cursor(), |range| range.start);
        put(input, range, text.clone(), window, cx);
        self.0 = Some(Region { start, text });
    }

    /// Put the final `text` over the region, else at the cursor: it is the
    /// user's from here on.
    pub fn confirm(
        &mut self,
        input: &Entity<TextareaState>,
        text: String,
        window: &mut Window,
        cx: &mut App,
    ) {
        let range = self.take(input, cx);
        put(input, range, text, window, cx);
    }

    /// Take the region out of `input`, leaving every other byte as it was,
    /// and whether there was one. One the user edited stays.
    pub fn remove(
        &mut self,
        input: &Entity<TextareaState>,
        window: &mut Window,
        cx: &mut App,
    ) -> bool {
        let range = self.take(input, cx);
        let found = range.is_some();
        if found {
            put(input, range, String::new(), window, cx);
        }
        found
    }
}

/// Write `text` over `range`, else at the cursor.
fn put(
    input: &Entity<TextareaState>,
    range: Option<Range<usize>>,
    text: String,
    window: &mut Window,
    cx: &mut App,
) {
    input.update(cx, |state, cx| match range {
        Some(range) => {
            state.set_selected_range(range, cx);
            state.replace(text, window, cx);
        }
        None => state.insert(text, window, cx),
    });
}
