//! A message for a session with what goes with it: as its composer held it
//! until its agent takes it, one of the Command center, or the `--prompt` of a
//! launch.

use std::sync::atomic::{AtomicU64, Ordering};

use gpui_kit::Entity;
use gpui_kit::component::input::TextareaState;

use super::attach::Beside;
use super::attachments::{self, AttachedFile, Attachment, Kind, PastedText};

/// What goes with a message's text, as it waits beside an input.
#[derive(Clone, Debug, Default)]
pub(crate) struct Attached {
    /// Each has its `[Image #N]` in the text.
    pub(crate) images: Vec<Attachment>,
    pub(crate) files: Vec<AttachedFile>,
    /// Each goes in place of its `[Pasted text #N]`.
    pub(crate) pasted: Vec<PastedText>,
}

impl Attached {
    /// It, beside the text of `input`.
    pub(crate) fn beside<'a>(&'a mut self, input: &'a Entity<TextareaState>) -> Beside<'a> {
        Beside {
            input,
            images: &mut self.images,
            files: &mut self.files,
            pasted: &mut self.pasted,
        }
    }

    pub(crate) fn same(&self, other: &Self) -> bool {
        let images = |of: &Self| of.images.iter().map(|image| image.key).collect::<Vec<_>>();
        let mut pasted = self.pasted.iter().zip(&other.pasted);
        images(self) == images(other)
            && self.files == other.files
            && self.pasted.len() == other.pasted.len()
            && pasted.all(|(one, two)| one.text == two.text)
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Message {
    /// Tells it from any other, also from one that says the same.
    pub(crate) id: u64,
    /// As it was written, with what stands in it for its images and pastes.
    pub(crate) text: String,
    pub(crate) attached: Attached,
}

impl Message {
    pub(crate) fn new(text: impl Into<String>, attached: Attached) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self {
            id: NEXT.fetch_add(1, Ordering::Relaxed),
            text: text.into(),
            attached,
        }
    }

    /// The words of one that Pi gave back, without its images, or that no
    /// input wrote: an `[Image #N]` in them stands for no attachment.
    pub(crate) fn only_words(text: &str) -> Self {
        attachments::chip_text(text).into()
    }

    /// Whether it says nothing: images or files alone are a message.
    pub(crate) fn is_blank(&self) -> bool {
        let Attached { images, files, .. } = &self.attached;
        self.text.trim().is_empty() && images.is_empty() && files.is_empty()
    }

    /// Whether `other` has the same text and the same with it.
    pub(crate) fn says_the_same(&self, other: &Self) -> bool {
        self.text == other.text && self.attached.same(&other.attached)
    }

    /// Its text, whole: the long pastes in place of what stands for them.
    pub(crate) fn words(&self) -> String {
        attachments::expand(&self.text, &self.attached.pasted)
    }

    /// It in a few words: its text, or the names of its files when it has none.
    pub(crate) fn summary(&self) -> String {
        if !self.text.trim().is_empty() {
            return attachments::chip_text(&self.text);
        }
        let files = self.attached.files.iter();
        let names: Vec<_> = files.map(|file| file.name.as_str()).collect();
        names.join(", ")
    }

    /// What `text` and what was `attached` to it say, and then this one: its
    /// images and pastes are numbered after theirs.
    pub(crate) fn after(self, text: &str, mut attached: Attached) -> Self {
        let Attached {
            images,
            files,
            pasted,
        } = self.attached;
        let own = [
            (Kind::Image, images.len(), attached.images.len()),
            (Kind::Pasted, pasted.len(), attached.pasted.len()),
        ];
        let own = own.iter().fold(self.text, |own, (kind, count, by)| {
            attachments::shift(&own, *kind, 1..=*count, *by)
        });
        attached.images.extend(images);
        attached.pasted.extend(pasted);
        for file in files {
            if !attached.files.iter().any(|f| f.canonical == file.canonical) {
                attached.files.push(file);
            }
        }
        let text = match (text.trim().is_empty(), own.is_empty()) {
            (true, _) => own,
            (false, true) => text.to_string(),
            (false, false) => format!("{text}\n{own}"),
        };
        Self::new(text, attached)
    }
}

impl From<String> for Message {
    fn from(text: String) -> Self {
        Self::new(text, Attached::default())
    }
}

impl From<&str> for Message {
    fn from(text: &str) -> Self {
        text.to_string().into()
    }
}
