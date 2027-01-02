//! Attaching to an input: the images, files and long pastes that wait beside
//! its text, and the chips that stand for them in it. A session's composer
//! has them; which rules judge a message with them is up to who sends it.

use std::ops::Range;
use std::path::PathBuf;

use gpui_kit::component::input::{InlineToken, InputContent, TextareaState};
use gpui_kit::*;

use super::attachments::{
    self, AttachedFile, Attachment, Kind, Loaded, PastedText, Rejection, find_tokens,
};
use crate::shared::language;

/// The id of the inline token over an image's `[Image #N]`, so the input
/// draws it with an image icon instead of a paste's file icon.
pub(super) const IMAGE_TOKEN_ID: &str = "image";

/// One of the tiles over an input, by its place (0-based) among its kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Tile {
    Image(usize),
    File(usize),
    Pasted(usize),
}

/// An input and what waits beside its text.
pub(crate) struct Beside<'a> {
    pub(crate) input: &'a Entity<TextareaState>,
    pub(crate) images: &'a mut Vec<Attachment>,
    pub(crate) files: &'a mut Vec<AttachedFile>,
    pub(crate) pasted: &'a mut Vec<PastedText>,
}

impl Beside<'_> {
    /// Attach what was dropped, pasted or picked, and tell why the rest
    /// wasn't: images wait as numbered thumbnails, files as cards, both in the
    /// strip above the input. Each new image also types its `[Image #N]` token
    /// at the cursor (N its place in the strip), shown as a chip; files type
    /// nothing. A file or image already waiting is not attached twice (one
    /// card, one token either way).
    pub(crate) fn attach(
        &mut self,
        loaded: Vec<Result<Loaded, Rejection>>,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<String> {
        let mut rejected = Vec::new();
        for result in loaded {
            match result {
                Ok(Loaded::Image(image)) => {
                    // The same bytes (a screenshot pasted twice, a file
                    // dropped twice) are the same image.
                    if !self.images.iter().any(|held| held.key == image.key) {
                        self.images.push(image);
                        self.type_token(Kind::Image, self.images.len(), window, cx);
                    }
                }
                Ok(Loaded::File(file)) => {
                    // One file is one tile, however its path is spelled (a
                    // symlink, a `./` in it): the canonical path decides.
                    if !self.files.iter().any(|f| f.canonical == file.canonical) {
                        self.files.push(file);
                    }
                }
                Err(rejection) => rejected.push(rejection),
            }
        }
        attachments::rejection_warning(&rejected)
    }

    /// Keep a long paste ([`attachments::is_long_paste`]) as an attachment,
    /// its `[Pasted text #N]` token at the cursor shown as a chip (a file
    /// icon and `#N`, see [`super::view::attach::attach_token`]);
    /// false: it's short, paste it as text.
    pub(crate) fn paste_text(&mut self, text: String, window: &mut Window, cx: &mut App) -> bool {
        if !attachments::is_long_paste(&text) {
            return false;
        }
        self.pasted.push(PastedText::new(text));
        self.type_token(Kind::Pasted, self.pasted.len(), window, cx);
        true
    }

    /// Type attachment `n`'s token of `kind` at the cursor as its chip,
    /// spaced from the word before it and followed by a space.
    fn type_token(&self, kind: Kind, n: usize, window: &mut Window, cx: &mut App) {
        self.input.update(cx, |state, cx| {
            let value = state.value();
            let before = value[..state.cursor().min(value.len())].chars().next_back();
            if attachments::needs_lead(before) {
                state.replace(" ", window, cx);
            }
            if state.replace_with_token(chip(kind, n), window, cx).is_err() {
                // Mid-composition the chip can't go in; the token still works.
                state.replace(attachments::token(kind, n), window, cx);
            }
            state.insert(" ", window, cx);
        });
    }

    /// Drop what `tile` shows. The text to set, without its token, for one
    /// that has it; later ones shift down.
    pub(crate) fn remove(&mut self, tile: Tile, cx: &App) -> Option<String> {
        let (kind, ix) = match tile {
            Tile::Image(ix) if ix < self.images.len() => {
                self.images.remove(ix);
                (Kind::Image, ix)
            }
            Tile::Pasted(ix) if ix < self.pasted.len() => {
                self.pasted.remove(ix);
                (Kind::Pasted, ix)
            }
            Tile::File(ix) if ix < self.files.len() => {
                self.files.remove(ix);
                return None;
            }
            _ => return None,
        };
        let text = self.input.read(cx).value();
        Some(attachments::remove_token(&text, kind, ix + 1))
    }

    /// After an edit: drop the pastes and images whose token left the text
    /// (deleted, cut, typed over) and renumber the rest, as removing their
    /// cards would. The text and the cursor to set, when some went.
    pub(crate) fn sync(&mut self, cx: &App) -> Option<(String, usize)> {
        if self.pasted.is_empty() && self.images.is_empty() {
            return None;
        }
        let (mut text, cursor) = {
            let state = self.input.read(cx);
            let text = state.value().to_string();
            let cursor = state.cursor().min(text.len());
            (text, cursor)
        };
        let pasted = attachments::present(&text, Kind::Pasted, self.pasted.len());
        let images = attachments::present(&text, Kind::Image, self.images.len());
        if pasted.len() == self.pasted.len() && images.len() == self.images.len() {
            return None;
        }
        retain_numbered(self.pasted, &pasted);
        retain_numbered(self.images, &images);
        let mut before = text[..cursor].to_string();
        for (kind, kept) in [(Kind::Pasted, &pasted), (Kind::Image, &images)] {
            before = attachments::renumber(&before, kind, kept);
            text = attachments::renumber(&text, kind, kept);
        }
        Some((text, before.len()))
    }

    /// `text` with the pastes' and images' tokens as chips, and the `others` it
    /// has.
    pub(crate) fn content(
        &self,
        text: &str,
        others: Vec<(Range<usize>, InlineToken)>,
    ) -> InputContent {
        let mut content = InputContent::new(text.to_string());
        for (kind, count) in [
            (Kind::Pasted, self.pasted.len()),
            (Kind::Image, self.images.len()),
        ] {
            for (range, n) in find_tokens(text, kind) {
                if (1..=count).contains(&n) {
                    content = content
                        .clone()
                        .with_token(range, chip(kind, n))
                        .unwrap_or(content);
                }
            }
        }
        for (range, token) in others {
            content = content.clone().with_token(range, token).unwrap_or(content);
        }
        content
    }
}

/// What a paste brings besides its text: its images' bytes, and the paths of
/// the files copied. None when it has neither.
pub(crate) fn copied(item: &ClipboardItem) -> Option<(Vec<Vec<u8>>, Vec<PathBuf>)> {
    let mut images = Vec::new();
    let mut paths = Vec::new();
    for entry in item.entries() {
        match entry {
            ClipboardEntry::Image(image) => images.push(image.bytes.clone()),
            ClipboardEntry::ExternalPaths(external) => {
                paths.extend(external.paths().iter().cloned())
            }
            _ => {}
        }
    }
    (!images.is_empty() || !paths.is_empty()).then_some((images, paths))
}

/// Read a paste's `images` off the UI thread (a BMP or TIFF screenshot is
/// re-encoded first), then have the view `attach` them.
pub(crate) fn read_copied<V: 'static>(
    images: Vec<Vec<u8>>,
    attach: Attach<V>,
    window: &mut Window,
    cx: &mut Context<V>,
) {
    let called = language::text(cx, "session.attachments.pasted_image");
    let load = move || {
        let images = images.into_iter();
        images
            .map(|bytes| Attachment::from_bytes(&called, bytes).map(Loaded::Image))
            .collect()
    };
    read(load, attach, window, cx);
}

/// How a view takes what was read for it.
type Attach<V> = fn(&mut V, Vec<Result<Loaded, Rejection>>, &mut Window, &mut Context<V>);

/// Run `load` on the background executor, then have the view `attach` what it
/// read.
pub(crate) fn read<V: 'static>(
    load: impl FnOnce() -> Vec<Result<Loaded, Rejection>> + Send + 'static,
    attach: Attach<V>,
    window: &mut Window,
    cx: &mut Context<V>,
) {
    let loading = cx.background_executor().spawn(async move { load() });
    cx.spawn_in(window, async move |this, cx| {
        let loaded = loading.await;
        let _ = this.update_in(cx, |this, window, cx| attach(this, loaded, window, cx));
    })
    .detach();
}

/// Ask for files or images, for the view to `attach`.
pub(crate) fn pick<V: 'static>(
    attach: fn(&mut V, Vec<PathBuf>, &mut Window, &mut Context<V>),
    window: &mut Window,
    cx: &mut Context<V>,
) {
    let prompt = language::text(cx, "session.submit.attach_prompt");
    let paths = cx.prompt_for_paths(PathPromptOptions {
        files: true,
        directories: false,
        multiple: true,
        prompt: Some(prompt.into()),
    });
    cx.spawn_in(window, async move |this, cx| {
        let Ok(Ok(Some(paths))) = paths.await else {
            return;
        };
        let _ = this.update_in(cx, |this, window, cx| attach(this, paths, window, cx));
    })
    .detach();
}

/// Keep the items of `items` whose 1-based number is in `kept` (ascending).
fn retain_numbered<T>(items: &mut Vec<T>, kept: &[usize]) {
    let mut number = 0;
    items.retain(|_| {
        number += 1;
        kept.binary_search(&number).is_ok()
    });
}

/// The chip attachment `n` of `kind` shows as in the input over its token:
/// `#N`, after the renderer's icon (a file for a paste, a picture for an
/// image). The icon is not an emoji in the label: gpui-kit's tokens draw
/// stray glyphs after an emoji label.
pub(super) fn chip(kind: Kind, n: usize) -> InlineToken {
    let id = match kind {
        Kind::Pasted => "pasted-text",
        Kind::Image => IMAGE_TOKEN_ID,
    };
    InlineToken::new(id, attachments::token(kind, n)).with_label(format!("#{n}"))
}
