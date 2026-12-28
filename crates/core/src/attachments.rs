//! What a prompt carries besides its typed text, as far as that is rules
//! only: regular files named by path in the prompt, long pasted texts, and the
//! `[Pasted text #N]` and `[Image #N]` composer tokens that stand for the
//! pastes and the images. Reading a path,
//! sniffing and encoding an image and decoding conversation images need GPUI
//! and the filesystem: they stay in the app
//! (`features/session/attachments.rs`), which calls this module.

use std::borrow::Cow;
use std::fmt;
use std::ops::{Range, RangeBounds};
use std::path::{Path, PathBuf};

use crate::backend::Backend;

// ── Files ──────────────────────────────────────────────────────────────────

/// The largest file the session host keeps for an upload, matching
/// `gentle-shell-server`'s `save_file` limit (15 MiB).
pub const MAX_HOST_FILE_BYTES: u64 = 15 * 1024 * 1024;

/// A regular file waiting in the composer, sent to the agent by path: the
/// agent reads it with its own tools, nothing of it is inlined.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AttachedFile {
    /// The file's name, as its card and the sent prompt name it.
    pub name: String,
    /// The file as it was dropped or picked: what its card, its tooltip and
    /// the prompt name it by. When `remote` is set this is the absolute host
    /// path the other machine returned, not a path on this computer.
    pub path: PathBuf,
    /// [`AttachedFile::path`] with symlinks and `.`/`..` resolved, as far as
    /// the disk could (the path itself when it could not): two spellings of one
    /// file are one attachment, while the prompt still names `path`. A hard
    /// link keeps a path of its own: only the file's inode would tell.
    pub canonical: PathBuf,
    /// Its size in bytes, as its card shows it.
    pub bytes: u64,
    /// The machine the file lives on when it was uploaded from a remote tab:
    /// `None` for a file on this computer.
    pub remote: Option<String>,
}

/// The `save_file` request that gives the session host `name` with bytes
/// encoded as base64 `data`; the host answers with `{"path": …}`.
pub fn save_file_command(name: &str, data: &str) -> serde_json::Value {
    serde_json::json!({"type": "save_file", "name": name, "data": data})
}

/// Why a file was not attached.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Rejection {
    /// A folder: only files attach.
    Folder {
        name: String,
    },
    Unsupported {
        name: String,
    },
    TooLarge {
        name: String,
        bytes: u64,
    },
    Unreadable {
        name: String,
        error: String,
    },
    /// The line the prompt would name the file on has a line break in it —
    /// LF, CR, VT, FF, NEL, or a Unicode line or paragraph separator — and
    /// the `Attached files:` block names one file per line: it could not
    /// carry it.
    LineBreak {
        name: String,
    },
    /// The line the prompt would name the file on has another control
    /// character in it (a NUL, a tab, an escape), which would garble the
    /// block.
    ControlCharacter {
        name: String,
    },
    /// The path has no UTF-8 spelling, so no line of the prompt could name
    /// the file.
    NotUtf8 {
        name: String,
    },
}

impl fmt::Display for Rejection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Folder { name } => write!(f, "{name} is a folder; attach files instead."),
            Self::Unsupported { name } => {
                write!(
                    f,
                    "{name} is not a PNG, JPEG, GIF, WebP, BMP or TIFF image."
                )
            }
            Self::TooLarge { name, bytes } => write!(
                f,
                "{name} is {:.1} MB; images must be 20 MB or smaller.",
                *bytes as f64 / (1024.0 * 1024.0)
            ),
            Self::Unreadable { name, error } => write!(f, "Could not read {name}: {error}"),
            Self::LineBreak { name } => {
                write!(
                    f,
                    "{name} has a line break in its path; rename it to attach it."
                )
            }
            Self::ControlCharacter { name } => {
                write!(
                    f,
                    "{name} has a control character in its path; rename it to attach it."
                )
            }
            Self::NotUtf8 { name } => {
                write!(f, "{name} is not valid UTF-8; rename it to attach it.")
            }
        }
    }
}

/// The file's name, as its card and the prompt name it: the last part of
/// `path`, or the whole path when it has none.
pub fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

/// Why `path` can't be named in a prompt's `Attached files:` block, which
/// names one file per line: the line the prompt would carry has a line break
/// or another control character in it, or the file's own part of the path has
/// no UTF-8 spelling. `None` for a path the block can carry.
///
/// Judged on that line, not on the whole on-disk path (S14/R3-1): a folder
/// above the file that the block never names — it names a file inside `cwd`
/// by what is below it — can't stop the attach.
pub fn unprintable(path: &Path, cwd: &Path, backend: Option<&Backend>) -> Option<Rejection> {
    let name = file_name(path);
    let (named, named_cwd) = in_backend(path, cwd, backend);
    let line = relative(&named, &named_cwd);
    if line.chars().any(is_line_break) {
        return Some(Rejection::LineBreak { name });
    }
    if line.chars().any(char::is_control) {
        return Some(Rejection::ControlCharacter { name });
    }
    // Whether the block names the file relatively is the same question in
    // either spelling (a backend rewrites the folder and the path alike), so
    // the file's own bytes are read here: a byte with no UTF-8 spelling would
    // reach the prompt as U+FFFD wherever the text comes from.
    suffix(path, cwd)
        .unwrap_or(path)
        .to_str()
        .is_none()
        .then_some(Rejection::NotUtf8 { name })
}

/// Whether `c` ends the line it is on: the control characters that are line
/// breaks (LF, CR, VT, FF, NEL) and the Unicode line and paragraph
/// separators. Every other control character is [`char::is_control`]'s.
fn is_line_break(c: char) -> bool {
    matches!(
        c,
        '\n' | '\r' | '\u{0b}' | '\u{0c}' | '\u{85}' | '\u{2028}' | '\u{2029}'
    )
}

/// Where a prompt names `path`, a path on this computer: as `backend` reads
/// it, relative to `cwd` (read there too) with `/` separators when it is
/// inside it, else absolute. A path the backend can't reach, and a tab with
/// no backend yet, keep this computer's spelling.
fn message_path(path: &Path, cwd: &Path, backend: Option<&Backend>) -> String {
    let (path, cwd) = in_backend(path, cwd, backend);
    relative(&path, &cwd)
}

/// `path` and `cwd` in one spelling: both as `backend` reads them, or both as
/// this computer does when it can't reach either.
fn in_backend<'a>(
    path: &'a Path,
    cwd: &'a Path,
    backend: Option<&Backend>,
) -> (Cow<'a, Path>, Cow<'a, Path>) {
    match backend.and_then(|backend| mapped(path, cwd, backend)) {
        Some((path, cwd)) => (
            Cow::Owned(PathBuf::from(path)),
            Cow::Owned(PathBuf::from(cwd)),
        ),
        None => (Cow::Borrowed(path), Cow::Borrowed(cwd)),
    }
}

/// Both ends of [`message_path`] as `backend` reads them, or `None` when it
/// can't reach either.
fn mapped(path: &Path, cwd: &Path, backend: &Backend) -> Option<(String, String)> {
    Some((
        backend.path(&path.to_string_lossy())?,
        backend.path(&cwd.to_string_lossy())?,
    ))
}

/// `path` inside `cwd` and below it: the rest of it; `None` when `path` is
/// `cwd` itself or outside it.
fn suffix<'a>(path: &'a Path, cwd: &Path) -> Option<&'a Path> {
    path.strip_prefix(cwd)
        .ok()
        .filter(|rest| !rest.as_os_str().is_empty())
}

/// `path` inside `cwd`: the rest of it with `/` separators; else `path` as it
/// is.
fn relative(path: &Path, cwd: &Path) -> String {
    match suffix(path, cwd) {
        Some(rest) => rest
            .components()
            .map(|part| part.as_os_str().to_string_lossy())
            .collect::<Vec<_>>()
            .join("/"),
        None => path.display().to_string(),
    }
}

/// `text` followed by the block naming `files`, one path per line; the block
/// alone when `text` is blank. Contents stay out: the agent reads them. A
/// file uploaded to another machine is named by its absolute host path,
/// marked with the machine it lives on.
pub fn with_files(
    text: &str,
    files: &[AttachedFile],
    cwd: &Path,
    backend: Option<&Backend>,
) -> String {
    if files.is_empty() {
        return text.to_string();
    }
    let block = files
        .iter()
        .map(|file| match &file.remote {
            Some(machine) => format!("- {} (on {machine})", file.path.to_string_lossy()),
            None => format!("- {}", message_path(&file.path, cwd, backend)),
        })
        .collect::<Vec<_>>()
        .join("\n");
    if text.trim().is_empty() {
        format!("Attached files:\n{block}")
    } else {
        format!("{text}\n\nAttached files:\n{block}")
    }
}

/// The block [`with_files`] writes: its opening line.
const FILES_HEADER: &str = "Attached files:";

/// Out of a sent message, the text the person wrote and the paths of the
/// `Attached files:` block it carries, in order: only the block
/// [`with_files`] wrote comes out (the message's last lines, a `- ` path per
/// line, after a blank line or at its very start). Anything else — a text
/// that mentions the header, a block that is not last, a line without `- ` —
/// stays in the body. The body has no trailing blank lines. A path comes
/// without the machine it was marked with ([`without_machine`]).
pub fn split_files(message: &str) -> (&str, Vec<&str>) {
    let trimmed = message.trim_end();
    // Line starts, so the block's lines and the body stay slices of `trimmed`.
    let mut starts = vec![0];
    starts.extend(trimmed.match_indices('\n').map(|(at, _)| at + 1));
    let line = |ix: usize| {
        let start = starts[ix];
        let end = starts.get(ix + 1).copied().unwrap_or(trimmed.len());
        trimmed[start..end]
            .trim_end_matches('\n')
            .trim_end_matches('\r')
    };
    // The block's paths, from the last line up.
    let mut files = Vec::new();
    let mut ix = starts.len();
    while ix > 0 {
        let text = line(ix - 1);
        match text.strip_prefix("- ").filter(|path| !path.is_empty()) {
            Some(path) => files.push(without_machine(path)),
            None => break,
        }
        ix -= 1;
    }
    // Before them, the header; and before it, the blank line the text ended
    // on (nothing at all, when the message is only the block).
    let Some(header_ix) = ix.checked_sub(1).filter(|_| !files.is_empty()) else {
        return (trimmed, Vec::new());
    };
    if line(header_ix) != FILES_HEADER {
        return (trimmed, Vec::new());
    }
    let body = match header_ix.checked_sub(1) {
        None => "",
        Some(blank_ix) if line(blank_ix).is_empty() => trimmed[..starts[blank_ix]].trim_end(),
        Some(_) => return (trimmed, Vec::new()),
    };
    files.reverse();
    (body, files)
}

/// A `path` of the block without the ` (on machine)` [`with_files`] marks an
/// uploaded file's with. Those are absolute, on a machine of any system, so a
/// relative path is whole.
fn without_machine(path: &str) -> &str {
    let absolute = path.starts_with(['/', '\\']) || path.get(1..3) == Some(":\\");
    match path.rsplit_once(" (on ") {
        Some((file, machine)) if absolute && machine.ends_with(')') => file,
        _ => path,
    }
}

/// The note Pi ends a message with for an image it made smaller.
fn is_shrunk_note(line: &str) -> bool {
    static NOTE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"^\[Image: original [1-9][0-9]*x[1-9][0-9]*, displayed at [1-9][0-9]*x[1-9][0-9]*\. Multiply coordinates by [0-9]+\.[0-9]{2} to map to original image\.\]$").expect("valid image resize note")
    });
    NOTE.is_match(line)
}

/// The same for one it couldn't make small enough, and left out.
fn is_left_out_note(line: &str) -> bool {
    line == "[Image omitted: could not be resized below the inline image size limit.]"
}

/// `message` without the last lines that are a `note`, one for each of its
/// `images` at most.
fn without_notes(message: &str, images: usize, note: impl Fn(&str) -> bool) -> &str {
    let mut prefix = message;
    for _ in 0..images {
        let left = prefix.trim_end();
        let (rest, last) = left.rsplit_once('\n').unwrap_or(("", left));
        if !note(last) {
            break;
        }
        prefix = rest.trim_end();
    }
    prefix
}

/// Whether a message that the conversation shows, with `shown_images`, is
/// `sent`, which had `images`: Pi adds a note under it for each one it made
/// smaller or left out. In one without images those words are the user's.
pub fn is_sent(shown: &str, shown_images: usize, sent: &str, images: usize) -> bool {
    let sent = sent.trim();
    if shown.trim() == sent && shown_images == images {
        return true;
    }
    let words = without_notes(shown, images, |line| {
        is_shrunk_note(line) || is_left_out_note(line)
    });
    let notes = shown[words.len()..].lines();
    let left_out = notes.filter(|line| is_left_out_note(line)).count();
    words.trim() == sent && shown_images + left_out == images
}

/// Transcript display text; never used to build the outbound prompt.
pub fn mixed_attachment_text(message: &str, images: usize) -> &str {
    let prefix = without_notes(message, images, is_shrunk_note);
    if prefix.len() < message.len() && !split_files(prefix).1.is_empty() {
        prefix
    } else {
        message
    }
}

/// A skill the harness expanded in a sent message: the whole message is
/// `<skill name="N" location="L">\nBODY\n</skill>` and, when the user typed
/// any, the args after it, separated by one or two line feeds (see
/// [`parse_skill_block`]). The location is matched but not kept: nothing
/// shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkillBlock<'a> {
    pub name: &'a str,
    /// The skill's loaded content.
    pub body: &'a str,
    /// What the user typed after `/skill:name`.
    pub args: Option<&'a str>,
}

/// Match a live echo against the original submitted skill command.
pub fn parse_skill_block<'a>(message: &'a str, original: &str) -> Option<SkillBlock<'a>> {
    let invocation = original.trim().strip_prefix("/skill:")?;
    let (name, args) = invocation
        .split_once(char::is_whitespace)
        .unwrap_or((invocation, ""));
    let args = args.trim();
    let (envelope, args) = if args.is_empty() {
        (message, None)
    } else {
        // The harness joins the envelope and the args with a blank line, but
        // a transcript read back through Pi can carry a single line feed:
        // both are accepted so the args stay visible either way.
        let prefix = message.strip_suffix(args)?.strip_suffix('\n')?;
        let envelope = prefix.strip_suffix('\n').unwrap_or(prefix);
        (envelope, Some(&message[message.len() - args.len()..]))
    };
    static BLOCK: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(
            r#"\A<skill name="([^"\n]+)" location="([^"\n]+)">\n([\s\S]*)\n</skill>\z"#,
        )
        .expect("valid skill block")
    });
    let caps = BLOCK.captures(envelope)?;
    let echoed_name = caps.get(1)?.as_str();
    if echoed_name != name {
        return None;
    }
    Some(SkillBlock {
        name: echoed_name,
        body: caps.get(3)?.as_str(),
        args,
    })
}

/// Sent text without the `Attached files:` block.
pub fn typed(message: &str) -> &str {
    split_files(message).0
}

/// How a sent message reads where its files have no cards (a preview, a
/// title): its body, or the names of the files it attached when it carried
/// no text of its own.
pub fn summary(message: &str) -> String {
    let (body, files) = split_files(message);
    if !body.is_empty() {
        return body.to_string();
    }
    files
        .iter()
        .map(|path| path.rsplit(['/', '\\']).next().unwrap_or(path))
        .collect::<Vec<_>>()
        .join(", ")
}

/// The warning for the `files` `exists` says are gone from disk, naming each
/// on its own line: nothing is sent until they are removed from the
/// composer. `None` when they are all there. A remote file lives on its
/// host, so it is not checked here.
pub fn missing_files(files: &[AttachedFile], exists: impl Fn(&Path) -> bool) -> Option<String> {
    let gone = files
        .iter()
        .filter(|file| file.remote.is_none() && !exists(&file.path))
        .map(|file| {
            format!(
                "{} is no longer there; remove it from the attachments to send.",
                file.name
            )
        })
        .collect::<Vec<_>>();
    (!gone.is_empty()).then(|| gone.join("\n"))
}

/// The one warning a set of refused paths gives, naming each on its own
/// line: a single refusal keeps the text it always had. `None` when nothing
/// was refused.
pub fn rejection_warning(rejections: &[Rejection]) -> Option<String> {
    match rejections {
        [] => None,
        [one] => Some(one.to_string()),
        many => Some(
            many.iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join("\n"),
        ),
    }
}

/// A file's size as its card shows it: "12 B", "2.0 KB", "3.0 MB",
/// "5.0 GB", "1.0 TB". One decimal, rounded as it always was; the tenth
/// shown never reads 1024.0: a size that would round to it shows in the next
/// unit ("1.0 MB", "1.0 GB", "1.0 TB"). TB is the last unit.
pub fn human_size(bytes: u64) -> String {
    const KB: u64 = 1024;
    const MB: u64 = KB * 1024;
    const GB: u64 = MB * 1024;
    const TB: u64 = GB * 1024;
    if bytes < KB {
        return format!("{bytes} B");
    }
    // `{:.1}` rounds a tie to even, so a size the request did not touch
    // reads as it always did (1280 B is "1.2 KB", not "1.3 KB"); the text
    // it gives is also what tells a tier from reading 1024.0, which then
    // hands the size to the next tier.
    let tenths = |unit: u64| format!("{:.1}", bytes as f64 / unit as f64);
    let kilobytes = tenths(KB);
    if bytes < MB && kilobytes != "1024.0" {
        return format!("{kilobytes} KB");
    }
    let megabytes = tenths(MB);
    if bytes < GB && megabytes != "1024.0" {
        return format!("{megabytes} MB");
    }
    let gigabytes = tenths(GB);
    if bytes < TB && gigabytes != "1024.0" {
        return format!("{gigabytes} GB");
    }
    format!("{} TB", tenths(TB))
}

// ── Tokens ─────────────────────────────────────────────────────────────────

/// What a composer token stands for. Each kind is numbered on its own:
/// `[Image #2]` is the second image in the strip (and in the prompt's
/// `images`), `[Pasted text #2]` the second paste.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Image,
    Pasted,
}

impl Kind {
    const fn name(self) -> &'static str {
        match self {
            Self::Image => "Image",
            Self::Pasted => "Pasted text",
        }
    }

    /// `[` and the name: where a token of this kind starts.
    const fn open(self) -> &'static str {
        match self {
            Self::Image => "[Image",
            Self::Pasted => "[Pasted text",
        }
    }
}

/// The composer token for attachment `n` (1-based) of `kind`.
pub fn token(kind: Kind, n: usize) -> String {
    format!("[{} #{n}]", kind.name())
}

/// Whether a token inserted after `before` needs a space ahead of it.
pub fn needs_lead(before: Option<char>) -> bool {
    before.is_some_and(|c| !c.is_whitespace())
}

/// A sent message's text with each `[Image #N]` token shown as `🖼 #N`.
pub fn chip_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut last = 0;
    for (range, number) in find_tokens(text, Kind::Image) {
        out.push_str(&text[last..range.start]);
        out.push_str(&format!("🖼 #{number}"));
        last = range.end;
    }
    out.push_str(&text[last..]);
    out
}

/// Every token of `kind` in `text`, spelled `[Image #N]` or `[Image#N]`
/// (`[Pasted text #N]` or `[Pasted text#N]`): byte range and number.
pub fn find_tokens(text: &str, kind: Kind) -> Vec<(Range<usize>, usize)> {
    let open = kind.open();
    let mut found = Vec::new();
    let mut from = 0;
    while let Some(offset) = text[from..].find(open) {
        let start = from + offset;
        let mut rest = &text[start + open.len()..];
        rest = rest.strip_prefix(' ').unwrap_or(rest);
        let parsed = rest.strip_prefix('#').and_then(|rest| {
            let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
            let number = rest[..digits].parse::<usize>().ok()?;
            rest[digits..].starts_with(']').then_some((number, digits))
        });
        match parsed {
            Some((number, digits)) => {
                let end = text.len() - rest.len() + 1 + digits + 1;
                found.push((start..end, number));
                from = end;
            }
            None => from = start + open.len(),
        }
    }
    found
}

/// `text` after attachment `removed` of `kind` is dropped: its token goes
/// (with one adjoining space) and later tokens of that kind shift down so
/// `#N` stays the N-th one.
pub fn remove_token(text: &str, kind: Kind, removed: usize) -> String {
    let mut out = String::with_capacity(text.len());
    let mut last = 0;
    for (range, number) in find_tokens(text, kind) {
        out.push_str(&text[last..range.start]);
        last = range.end;
        if number == removed {
            if text[last..].starts_with(' ') {
                last += 1;
            } else if out.ends_with(' ') {
                out.pop();
            }
        } else if number > removed {
            out.push_str(&token(kind, number - 1));
        } else {
            out.push_str(&text[range]);
        }
    }
    out.push_str(&text[last..]);
    out
}

/// Which of the `count` attachments of `kind` still have a token in `text`:
/// their numbers, ascending, each once.
pub fn present(text: &str, kind: Kind, count: usize) -> Vec<usize> {
    let mut numbers: Vec<usize> = find_tokens(text, kind)
        .into_iter()
        .map(|(_, number)| number)
        .filter(|number| (1..=count).contains(number))
        .collect();
    numbers.sort_unstable();
    numbers.dedup();
    numbers
}

/// `text` once only the attachments of `kind` `kept` (ascending, from
/// [`present`]) remain: the i-th kept one's tokens become `#i`. Numbers not
/// kept (typed past the last attachment) stay as typed.
pub fn renumber(text: &str, kind: Kind, kept: &[usize]) -> String {
    let mut out = String::with_capacity(text.len());
    let mut last = 0;
    for (range, number) in find_tokens(text, kind) {
        out.push_str(&text[last..range.start]);
        match kept.binary_search(&number) {
            Ok(ix) => out.push_str(&token(kind, ix + 1)),
            Err(_) => out.push_str(&text[range.clone()]),
        }
        last = range.end;
    }
    out.push_str(&text[last..]);
    out
}

/// `text` after `by` other attachments of `kind`: its tokens with one of
/// `numbers` move up by as many. Any other number stays as typed.
pub fn shift(text: &str, kind: Kind, numbers: impl RangeBounds<usize>, by: usize) -> String {
    let mut out = String::with_capacity(text.len());
    let mut last = 0;
    for (range, number) in find_tokens(text, kind) {
        if by > 0 && numbers.contains(&number) {
            out.push_str(&text[last..range.start]);
            out.push_str(&token(kind, number.saturating_add(by)));
            last = range.end;
        }
    }
    out.push_str(&text[last..]);
    out
}

// ── Pasted text ────────────────────────────────────────────────────────────

/// A paste of at least this many lines, or this many characters, is kept
/// as a `[Pasted text #N]` attachment instead of being inserted: below
/// either, it pastes as text.
const PASTE_LINES: usize = 6;
const PASTE_CHARS: usize = 800;

/// Lines and columns of a pasted text its card's tile shows.
const PREVIEW_LINES: usize = 8;
const PREVIEW_COLUMNS: usize = 24;

/// A long paste waiting in the composer, sent in place of its token.
#[derive(Clone, Debug)]
pub struct PastedText {
    /// Exactly what was pasted.
    pub text: String,
    /// [`line_count`] of `text`.
    pub lines: usize,
    /// The first lines, cut short, for the card's tile.
    pub preview: String,
}

impl PastedText {
    pub fn new(text: String) -> Self {
        Self {
            lines: line_count(&text),
            preview: preview(&text),
            text,
        }
    }
}

/// Lines in `text`: `\n` and `\r\n` both end one, and a final line break
/// does not start another.
fn line_count(text: &str) -> usize {
    text.lines().count()
}

/// Whether a pasted `text` is long enough to become an attachment (see
/// [`PASTE_LINES`]). Blank pastes never are.
pub fn is_long_paste(text: &str) -> bool {
    !text.trim().is_empty()
        && (text.lines().nth(PASTE_LINES - 1).is_some()
            || text.chars().nth(PASTE_CHARS - 1).is_some())
}

/// The first lines of `text`, each cut to a few columns, tabs as spaces.
fn preview(text: &str) -> String {
    text.lines()
        .take(PREVIEW_LINES)
        .map(|line| {
            line.chars()
                .take(PREVIEW_COLUMNS)
                .collect::<String>()
                .replace('\t', "  ")
                .trim_end()
                .to_string()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// `text` with each `[Pasted text #N]` replaced by the N-th of `pasted`,
/// verbatim. Tokens past the last paste stay as typed, and tokens inside a
/// pasted text are its own content: they are not expanded again.
pub fn expand(text: &str, pasted: &[PastedText]) -> String {
    let tokens = find_tokens(text, Kind::Pasted);
    let pasted_len: usize = pasted.iter().map(|p| p.text.len()).sum();
    let mut out = String::with_capacity(text.len() + pasted_len);
    let mut last = 0;
    for (range, number) in tokens {
        let Some(paste) = number.checked_sub(1).and_then(|ix| pasted.get(ix)) else {
            continue;
        };
        out.push_str(&text[last..range.start]);
        out.push_str(&paste.text);
        last = range.end;
    }
    out.push_str(&text[last..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A file as a prompt names it; only its path matters to the block.
    fn file(path: &str) -> AttachedFile {
        AttachedFile {
            name: path.rsplit('/').next().unwrap().to_string(),
            path: PathBuf::from(path),
            canonical: PathBuf::from(path),
            bytes: 0,
            remote: None,
        }
    }

    /// A file with a name and a path of its own (a host path, on Windows).
    fn named(name: &str, path: &str) -> AttachedFile {
        AttachedFile {
            name: name.to_string(),
            path: PathBuf::from(path),
            canonical: PathBuf::from(path),
            bytes: 0,
            remote: None,
        }
    }

    /// A file uploaded to the machine `machine`, at `path` there.
    fn remote_file(name: &str, path: &str, machine: &str) -> AttachedFile {
        AttachedFile {
            name: name.to_string(),
            path: PathBuf::from(path),
            canonical: PathBuf::from(path),
            bytes: 0,
            remote: Some(machine.to_string()),
        }
    }

    /// S9: the host request that keeps a file's bytes under `name`.
    #[test]
    fn save_file_command_carries_the_name_and_base64_data() {
        assert_eq!(
            save_file_command("report.pdf", "aGVsbG8="),
            serde_json::json!({"type": "save_file", "name": "report.pdf", "data": "aGVsbG8="})
        );
    }

    /// S6: a remote file's absolute host path is named as the host returned
    /// it, marked with the machine it lives on, whatever this computer's
    /// folder or backend is; local files keep their old block byte for byte.
    #[test]
    fn remote_files_are_named_by_their_host_path_and_machine() {
        let cwd = Path::new("/work");
        let wsl = Backend::Wsl {
            distro: "Ubuntu".to_string(),
        };
        let files = [
            named("main.rs", "/work/src/main.rs"),
            remote_file(
                "report.pdf",
                "/srv/gentle/uploads/s1/abc/report.pdf",
                "studio",
            ),
        ];
        assert_eq!(
            with_files("look", &files, cwd, Some(&wsl)),
            "look\n\nAttached files:\n- src/main.rs\n- /srv/gentle/uploads/s1/abc/report.pdf (on studio)"
        );
        // A host path under the local folder is still the host's absolute path.
        let remote = [remote_file("report.pdf", "/work/report.pdf", "studio")];
        assert_eq!(
            with_files("", &remote, cwd, None),
            "Attached files:\n- /work/report.pdf (on studio)"
        );
        let message = with_files("look", &files, cwd, Some(&wsl));
        assert_eq!(split_files(&message).0, "look");
        assert_eq!(
            split_files(&message).1,
            vec!["src/main.rs", "/srv/gentle/uploads/s1/abc/report.pdf"]
        );
        assert_eq!(typed(&message), "look");
    }

    /// What shows a sent file (its tile, a preview) gets its path, without
    /// the machine the agent is told of; a relative path is never a remote
    /// file's, so its name stays whole.
    #[test]
    fn a_sent_remote_file_reads_without_its_machine() {
        for (path, shown) in [
            ("/up/1/report.pdf (on studio)", "/up/1/report.pdf"),
            (r"C:\up\1\report.pdf (on the pc)", r"C:\up\1\report.pdf"),
            ("/up/a (on b)/c.pdf (on studio)", "/up/a (on b)/c.pdf"),
            (
                "/Users/me/plan (on hold).pdf",
                "/Users/me/plan (on hold).pdf",
            ),
            ("docs/plan (on hold)", "docs/plan (on hold)"),
        ] {
            let message = format!("look\n\nAttached files:\n- {path}");
            assert_eq!(split_files(&message), ("look", vec![shown]));
        }
        let only = "Attached files:\n- /up/1/report.pdf (on studio)";
        assert_eq!(summary(only), "report.pdf");
    }

    /// A remote file lives on its host: it is never checked against this
    /// computer's disk, while local files still are.
    #[test]
    fn remote_files_are_not_checked_against_this_computers_disk() {
        let files = [
            named("local.txt", "/definitely/missing/local.txt"),
            remote_file("report.pdf", "/srv/uploads/report.pdf", "studio"),
        ];
        assert_eq!(
            missing_files(&files, |path| {
                path != Path::new("/definitely/missing/local.txt")
                    && path != Path::new("/srv/uploads/report.pdf")
            })
            .as_deref(),
            Some("local.txt is no longer there; remove it from the attachments to send.")
        );
        assert_eq!(missing_files(&files[1..], |_| false), None);
    }

    /// Probe S2/S6: local blocks are unchanged, remote ones carry the host
    /// path and machine, and this disk is never asked about a host path.
    #[test]
    fn probe_prompt_block_and_disk_check_for_local_and_remote_files() {
        let cwd = Path::new("/work");
        assert_eq!(with_files("just text", &[], cwd, None), "just text");
        assert_eq!(with_files("", &[], cwd, None), "");
        let local = [named("notes.txt", "/work/dir/notes.txt")];
        assert_eq!(
            with_files("hi", &local, cwd, None),
            "hi\n\nAttached files:\n- dir/notes.txt"
        );
        let remote = [remote_file(
            "my notes.txt",
            "/var/tmp/x/my notes.txt",
            "studio",
        )];
        assert_eq!(
            with_files("hi", &remote, cwd, None),
            "hi\n\nAttached files:\n- /var/tmp/x/my notes.txt (on studio)"
        );
        let hit = std::cell::Cell::new(false);
        assert_eq!(
            missing_files(&remote, |_| {
                hit.set(true);
                false
            }),
            None
        );
        assert!(!hit.get(), "the host path was never asked of this disk");
        assert!(missing_files(&local, |_| false).is_some());
    }

    /// S4: files are sent as paths in a short block after the text, relative
    /// to the agent's folder when they are inside it, else absolute; a
    /// prompt with only files is the block alone.
    #[test]
    fn resize_notes_following_a_mixed_attachment_block_are_display_metadata() {
        let original = "What are these files?\n\nAttached files:\n- AGENTS.md";
        let notes = "[Image: original 3840x2160, displayed at 2000x1125. Multiply coordinates by 1.92 to map to original image.]\n[Image: original 2400x1334, displayed at 2000x1112. Multiply coordinates by 1.20 to map to original image.]";
        let echoed = format!("{original}\n\n{notes}");
        assert_eq!(
            split_files(mixed_attachment_text(&echoed, 2)),
            ("What are these files?", vec!["AGENTS.md"])
        );
        assert_eq!(mixed_attachment_text(&echoed, 0), echoed);
        let prose = format!("{echoed}\nKeep this paragraph.");
        assert_eq!(mixed_attachment_text(&prose, 2), prose);
    }

    #[test]
    fn files_are_sent_as_paths_after_the_text() {
        let cwd = Path::new("/work");
        assert_eq!(
            message_path(Path::new("/work/src/main.rs"), cwd, None),
            "src/main.rs"
        );
        assert_eq!(
            message_path(Path::new("/Users/me/Downloads/report.pdf"), cwd, None),
            "/Users/me/Downloads/report.pdf"
        );
        // A sibling whose name starts like the folder's is not inside it.
        assert_eq!(
            message_path(Path::new("/workshop/x.rs"), cwd, None),
            "/workshop/x.rs"
        );
        let files = [file("src/main.rs"), file("notes.txt")];
        assert_eq!(
            with_files("look", &files, cwd, None),
            "look\n\nAttached files:\n- src/main.rs\n- notes.txt"
        );
        assert_eq!(with_files("look", &[], cwd, None), "look");
        assert_eq!(
            with_files("", &files, cwd, None),
            "Attached files:\n- src/main.rs\n- notes.txt"
        );
        assert_eq!(
            with_files(" \n", &files[..1], cwd, None),
            "Attached files:\n- src/main.rs"
        );
    }

    /// S11: a prompt names paths as the agent's backend reads them: both the
    /// file and the folder (WSL reads `C:\a` as `/mnt/c/a`), so a file inside
    /// the folder stays relative there and one outside it is that backend's
    /// path. A path it can't reach, a local tab and a tab with no backend
    /// keep this computer's spelling, as before.
    #[test]
    fn paths_are_named_as_the_agents_backend_reads_them() {
        let wsl = Backend::Wsl {
            distro: "Ubuntu".to_string(),
        };
        let cwd = Path::new(r"C:\proj");
        let files = [
            named("main.rs", r"C:\proj\src\main.rs"),
            named("a.pdf", r"C:\Users\x\Downloads\a.pdf"),
        ];
        assert_eq!(
            with_files("look", &files, cwd, Some(&wsl)),
            "look\n\nAttached files:\n- src/main.rs\n- /mnt/c/Users/x/Downloads/a.pdf"
        );
        // A folder in a WSL share reads the same way.
        assert_eq!(
            with_files(
                "look",
                &[named("a.txt", r"\\wsl.localhost\Ubuntu\home\me\proj\a.txt")],
                Path::new(r"\\wsl.localhost\Ubuntu\home\me\proj"),
                Some(&wsl),
            ),
            "look\n\nAttached files:\n- a.txt"
        );
        // A network path the backend can't reach is named as it is here.
        assert_eq!(
            with_files(
                "look",
                &[named("x.pdf", r"\\nas\share\x.pdf")],
                cwd,
                Some(&wsl),
            ),
            "look\n\nAttached files:\n- \\\\nas\\share\\x.pdf"
        );
        // A local backend uses the host's path semantics, not WSL's.
        let root = std::env::current_dir().unwrap();
        let cwd = root.join("proj");
        let inside = cwd.join("src").join("main.rs");
        let outside = root.join("Downloads").join("a.pdf");
        let files = [
            named("main.rs", inside.to_str().unwrap()),
            named("a.pdf", outside.to_str().unwrap()),
        ];
        for backend in [None, Some(&Backend::Local)] {
            assert_eq!(
                with_files("look", &files, &cwd, backend),
                format!(
                    "look\n\nAttached files:\n- src/main.rs\n- {}",
                    outside.display()
                )
            );
        }
    }

    /// S9: the block `with_files` writes splits back into the text and the
    /// paths it names, so a sent message shows its files as cards while the
    /// agent still received the block: any text, files with spaces and
    /// unicode, files only, and a message without a block at all.
    #[test]
    fn a_sent_block_splits_back_into_text_and_paths() {
        let cwd = Path::new("/work");
        let files = [
            named(
                "Laboratorio 1.6.2 - Franki Jair.pdf",
                "/Users/me/Documents/Comu 3/Laboratorio 1.6.2 - Franki Jair.pdf",
            ),
            named("notas 日本.txt", "/work/src/notas 日本.txt"),
        ];
        for text in ["Qué te envio?", "línea uno\n\nlínea dos", "  indented  "] {
            let message = with_files(text, &files, cwd, None);
            let (body, paths) = split_files(&message);
            assert_eq!(body, text.trim_end(), "{message:?}");
            assert_eq!(
                paths,
                vec![
                    "/Users/me/Documents/Comu 3/Laboratorio 1.6.2 - Franki Jair.pdf",
                    "src/notas 日本.txt",
                ]
            );
        }
        // A prompt of files only carries no text.
        let only = with_files("", &files, cwd, None);
        assert_eq!(split_files(&only).0, "");
        assert_eq!(split_files(&only).1.len(), 2);
        // One file, and a message that carries no block at all.
        let one = with_files("look", &files[..1], cwd, None);
        assert_eq!(
            split_files(&one),
            (
                "look",
                vec!["/Users/me/Documents/Comu 3/Laboratorio 1.6.2 - Franki Jair.pdf"]
            )
        );
        assert_eq!(split_files("look\n\nmore"), ("look\n\nmore", Vec::new()));
        // Line endings that are CRLF split the same way.
        assert_eq!(
            split_files("hi\r\n\r\nAttached files:\r\n- a.pdf\r\n"),
            ("hi", vec!["a.pdf"])
        );
    }

    /// S9: only the trailing block comes out of a message. Text that merely
    /// mentions it, a block that is not last, a list without the header and a
    /// header without the blank line before it stay in the body.
    #[test]
    fn only_a_trailing_block_leaves_the_text() {
        for message in [
            "see Attached files: above",
            "Attached files:\n- a.pdf\nand then more",
            "text\n\nAttached files:\na.pdf",
            "- a.pdf\n- b.txt",
            "text\nAttached files:\n- a.pdf",
            "text\n\nAttached files:\n- a.pdf\nAttached files:\n- b.pdf",
            "text\n\n- a.pdf",
        ] {
            assert_eq!(split_files(message), (message, Vec::new()), "{message:?}");
        }
    }

    const SKILL: &str = "<skill name=\"docs\" location=\"/x/docs/SKILL.md\">\nReferences are relative.\n\n# Docs\n</skill>";

    /// S1: the harness's expansion of `/skill:name args` parses into its
    /// name, body and the args the user typed.
    #[test]
    fn a_skill_block_with_args_parses() {
        let message = format!("{SKILL}\n\nsummarize the ADRs");
        let block = parse_skill_block(&message, "/skill:docs summarize the ADRs").unwrap();
        assert_eq!(block.name, "docs");
        assert_eq!(block.body, "References are relative.\n\n# Docs");
        assert_eq!(block.args, Some("summarize the ADRs"));
    }

    #[test]
    fn impeccable_skill_accepts_both_arg_separators() {
        let block = "<skill name=\"impeccable\" location=\"/x/SKILL.md\">\n# Impeccable\n\nDesign polished interfaces.\n</skill>";
        for separator in ["\n", "\n\n"] {
            let message = format!("{block}{separator}test");
            let parsed = parse_skill_block(&message, "/skill:impeccable test").unwrap();
            assert_eq!(parsed.name, "impeccable");
            assert_eq!(parsed.body, "# Impeccable\n\nDesign polished interfaces.");
            assert_eq!(parsed.args, Some("test"));
        }
    }

    /// S1: a block alone has no args and reads as just the command.
    #[test]
    fn a_skill_block_without_args_parses() {
        let block = parse_skill_block(SKILL, "/skill:docs").unwrap();
        assert_eq!(block.args, None);
    }

    /// S1: args keep their own line breaks, blank lines included.
    #[test]
    fn skill_args_keep_their_newlines() {
        for separator in ["\n", "\n\n"] {
            let args = "line one\n\n</skill>\nline three";
            let body = "```xml\n</skill>\n```";
            let message =
                format!("<skill name=\"docs\" location=\"/x\">\n{body}\n</skill>{separator}{args}");
            let command = format!("/skill:docs {args}");
            let block = parse_skill_block(&message, &command).unwrap();
            assert_eq!(block.args, Some(args));
            assert_eq!(block.body, body);
            assert!(parse_skill_block(&message, &message).is_none());
            assert!(parse_skill_block(&message, "/skill:other").is_none());
        }
    }

    /// S1: only a whole message that is one block parses: plain text, a
    /// block after other text or before more blocks, a malformed block and
    /// text that merely types `<skill name=` stay as they are.
    #[test]
    fn anything_but_one_whole_skill_block_is_left_alone() {
        for message in [
            "plain text",
            "",
            &format!("before\n{SKILL}"),
            &format!("{SKILL}no newline before args"),
            &format!(" {SKILL}"),
            "<skill name=\"docs\">\nbody\n</skill>",
            "<skill name=\"docs\" location=\"/x\">\nbody",
            "<skill name=\"\" location=\"/x\">\nbody\n</skill>",
            "I typed <skill name=\"a\" location=\"b\">\nx\n</skill> myself",
            "use <skill name= literally",
        ] {
            assert!(
                parse_skill_block(message, "/skill:docs").is_none(),
                "{message:?}"
            );
        }
    }

    /// S2: without live confirmation a wrapper is ordinary text.
    #[test]
    fn an_unconfirmed_wrapper_reads_as_ordinary_text() {
        let with_args = format!("{SKILL}\n\nsummarize the ADRs");
        assert_eq!(typed(&with_args), with_args);
        assert_eq!(summary(&with_args), with_args);
        assert_eq!(typed(SKILL), SKILL);
        assert_eq!(summary(SKILL), SKILL);
        let with_files = format!("{SKILL}\n\nlook\n\nAttached files:\n- a.pdf");
        assert_eq!(typed(&with_files), format!("{SKILL}\n\nlook"));
        // Other messages are as before: the body without the file block.
        assert_eq!(typed("look\n\nAttached files:\n- a.pdf"), "look");
        assert_eq!(typed("Attached files:\n- a.pdf"), "");
        assert_eq!(typed("plain"), "plain");
        let lookalike = "use <skill name=\"a\" location=\"b\">\nx\n</skill>";
        assert_eq!(typed(lookalike), lookalike);
    }

    /// S9: where its files have no cards, a sent message reads as its body,
    /// or as the names of its files when it carried no text.
    #[test]
    fn a_prompt_reads_as_its_text_or_its_file_names() {
        let cwd = Path::new("/work");
        let files = [
            named("report.pdf", "/work/report.pdf"),
            named("notes.txt", "/work/notes.txt"),
        ];
        assert_eq!(summary(&with_files("look", &files, cwd, None)), "look");
        assert_eq!(
            summary(&with_files("", &files, cwd, None)),
            "report.pdf, notes.txt"
        );
        assert_eq!(summary("plain"), "plain");
        assert_eq!(summary(""), "");
    }

    /// S11: several refused paths give one warning naming each, one per line;
    /// a single refusal keeps the text it always had.
    #[test]
    fn refused_paths_give_one_warning_naming_each() {
        assert_eq!(rejection_warning(&[]), None);
        let folder = Rejection::Folder {
            name: "shots".to_string(),
        };
        assert_eq!(
            rejection_warning(std::slice::from_ref(&folder)).as_deref(),
            Some("shots is a folder; attach files instead.")
        );
        let unsupported = Rejection::Unsupported {
            name: "a.exe".to_string(),
        };
        assert_eq!(
            rejection_warning(&[folder, unsupported]).as_deref(),
            Some(
                "shots is a folder; attach files instead.\n\
                 a.exe is not a PNG, JPEG, GIF, WebP, BMP or TIFF image."
            )
        );
    }

    /// S11: a file gone from disk keeps the prompt from being sent, and the
    /// warning names each one so the user can remove them.
    #[test]
    fn a_gone_file_is_named_and_stops_the_send() {
        let files = [named("a.pdf", "/work/a.pdf"), named("b.txt", "/work/b.txt")];
        assert_eq!(missing_files(&files, |_: &Path| true), None);
        assert_eq!(
            missing_files(&files, |path| !path.ends_with("b.txt")).as_deref(),
            Some("b.txt is no longer there; remove it from the attachments to send.")
        );
        assert_eq!(
            missing_files(&files, |_: &Path| false).as_deref(),
            Some(
                "a.pdf is no longer there; remove it from the attachments to send.\n\
                 b.txt is no longer there; remove it from the attachments to send."
            )
        );
    }

    /// S11, S14: the block names one file per line, so a path whose line in it
    /// carries a line break (CR, LF, VT, FF, NEL, the Unicode line and
    /// paragraph separators) or any other control character is refused when
    /// attached, by name, instead of breaking the block; so is one with no
    /// UTF-8 spelling.
    #[test]
    fn paths_the_block_cannot_carry_are_refused() {
        let cwd = Path::new("/work");
        assert_eq!(unprintable(Path::new("/work/src/main.rs"), cwd, None), None);
        assert_eq!(
            unprintable(Path::new("/work/a\nb.txt"), cwd, None),
            Some(Rejection::LineBreak {
                name: "a\nb.txt".to_string()
            })
        );
        for separator in ['\r', '\u{0b}', '\u{0c}', '\u{85}', '\u{2028}', '\u{2029}'] {
            let path = PathBuf::from(format!("/work/a{separator}b.txt"));
            let rejection = unprintable(&path, cwd, None).expect("a line break");
            assert!(
                matches!(rejection, Rejection::LineBreak { .. }),
                "{separator:?}: {rejection:?}"
            );
            // The wording a line break always had keeps naming the file.
            assert_eq!(
                rejection.to_string(),
                format!("a{separator}b.txt has a line break in its path; rename it to attach it.")
            );
        }
        // Other control characters garble the line rather than end it.
        for control in ['\0', '\t', '\u{1b}', '\u{7f}'] {
            let path = PathBuf::from(format!("/work/a{control}b.txt"));
            assert_eq!(
                unprintable(&path, cwd, None).map(|r| r.to_string()),
                Some(format!(
                    "a{control}b.txt has a control character in its path; rename it to attach it."
                ))
            );
        }
    }

    /// S14/R3-1: what is judged is the line the prompt would carry, not the
    /// whole on-disk path: a printable file inside a folder whose own path an
    /// unprintable character or a byte with no UTF-8 spelling makes
    /// unprintable still attaches, named by its relative path.
    #[test]
    fn a_printable_file_in_an_unprintable_folder_attaches() {
        let cwd = Path::new("/work/two\nlines");
        let file = Path::new("/work/two\nlines/src/main.rs");
        assert_eq!(unprintable(file, cwd, None), None);
        assert_eq!(message_path(file, cwd, None), "src/main.rs");
        // The file's own name still decides: a line break in it is refused.
        let bad = Path::new("/work/two\nlines/a\nb.txt");
        assert!(matches!(
            unprintable(bad, cwd, None),
            Some(Rejection::LineBreak { .. })
        ));
        // Outside the folder the whole path is the line, so it is judged.
        assert!(matches!(
            unprintable(
                Path::new("/work/two\nlines/a.txt"),
                Path::new("/work"),
                None
            ),
            Some(Rejection::LineBreak { .. })
        ));
    }

    #[cfg(unix)]
    #[test]
    fn a_path_without_a_utf8_spelling_is_refused() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;
        let cwd = Path::new("/work");
        let path = cwd.join(OsStr::from_bytes(b"bad\xffname.txt"));
        // A tab that knows its backend keeps refusing it too: a path with no
        // spelling of its own has none through the backend either.
        for backend in [None, Some(&Backend::Local)] {
            let rejection = unprintable(&path, cwd, backend).expect("no UTF-8 spelling");
            assert!(
                matches!(rejection, Rejection::NotUtf8 { .. }),
                "{rejection:?}"
            );
            assert!(rejection.to_string().contains("is not valid UTF-8"));
        }
        // A folder above it with no UTF-8 spelling of its own is not the
        // file's problem when the block names the file relatively.
        let folder = cwd.join(OsStr::from_bytes(b"bad\xfffolder"));
        let inside = folder.join("notes.txt");
        for backend in [None, Some(&Backend::Local)] {
            assert_eq!(unprintable(&inside, &folder, backend), None);
        }
        assert_eq!(message_path(&inside, &folder, None), "notes.txt");
        let rejection = unprintable(&inside, cwd, None).expect("no UTF-8 spelling");
        assert!(
            matches!(rejection, Rejection::NotUtf8 { .. }),
            "{rejection:?}"
        );
        assert_eq!(
            rejection.to_string(),
            "notes.txt is not valid UTF-8; rename it to attach it."
        );
    }

    /// S14/R3-1: the line the block would carry is judged, so a break in a
    /// folder the block names counts: a file that is the folder itself is
    /// named by the whole path, and one below a subfolder whose own name
    /// carries a separator is named by that relative line.
    #[test]
    fn a_line_break_in_a_folder_the_block_names_is_refused() {
        let cwd = Path::new("/w\nx");
        assert_eq!(
            unprintable(cwd, cwd, None).map(|rejection| rejection.to_string()),
            Some("w\nx has a line break in its path; rename it to attach it.".to_string())
        );
        let separator = '\u{2028}';
        let path = PathBuf::from(format!("/a\nb/sub{separator}dir/ok.txt"));
        assert_eq!(
            unprintable(&path, Path::new("/a\nb"), None).map(|rejection| rejection.to_string()),
            Some("ok.txt has a line break in its path; rename it to attach it.".to_string())
        );
    }

    /// S11: sizes reach GB, and the tenth a card shows never reads 1024.0: a
    /// size that would round to it shows in the next unit. The small sizes'
    /// text is unchanged.
    #[test]
    fn sizes_reach_gigabytes() {
        assert_eq!(human_size(5), "5 B");
        assert_eq!(human_size(1023), "1023 B");
        assert_eq!(human_size(2048), "2.0 KB");
        assert_eq!(human_size(3 * 1024 * 1024), "3.0 MB");
        assert_eq!(human_size(1024 * 1024 * 1024), "1.0 GB");
        assert_eq!(human_size(5 * 1024 * 1024 * 1024), "5.0 GB");
        // Just below a unit: it rounds up to it instead of reading 1024.0.
        assert_eq!(human_size(1024 * 1024 - 1), "1.0 MB");
        assert_eq!(human_size(1048524), "1023.9 KB");
        assert_eq!(human_size(1048525), "1.0 MB");
        assert_eq!(human_size(1024 * 1024 * 1024 - 1), "1.0 GB");
        assert_eq!(human_size(1073689395), "1023.9 MB");
        assert_eq!(human_size(1073689396), "1.0 GB");
    }

    /// S14/R3-3: the sizes reach TB, and 1 TiB reads as one TB, never as
    /// "1024.0 GB"; the tiers below keep their text.
    #[test]
    fn sizes_reach_terabytes() {
        const GB: u64 = 1024 * 1024 * 1024;
        assert_eq!(human_size(GB), "1.0 GB");
        assert_eq!(human_size(2 * GB), "2.0 GB");
        assert_eq!(human_size(1024 * GB - 1), "1.0 TB");
        assert_eq!(human_size((1u64 << 40) - 1), "1.0 TB");
        assert_eq!(human_size(1024 * GB), "1.0 TB");
        assert_eq!(human_size(5 * 1024 * GB), "5.0 TB");
        assert_eq!(human_size(1536 * GB), "1.5 TB");
    }

    /// T9: every size the request did not change reads as it always did:
    /// one decimal, rounding a tie to even (1280 B is "1.2 KB", not "1.3
    /// KB"). The GB tier and the never-"1024.0" rule of S11 stay.
    #[test]
    fn sizes_the_request_did_not_touch_keep_their_reading() {
        assert_eq!(human_size(0), "0 B");
        assert_eq!(human_size(5), "5 B");
        assert_eq!(human_size(1023), "1023 B");
        assert_eq!(human_size(1024), "1.0 KB");
        assert_eq!(human_size(1280), "1.2 KB");
        assert_eq!(human_size(1536), "1.5 KB");
        assert_eq!(human_size(3 * 1024 * 1024), "3.0 MB");
        assert_eq!(human_size(1024 * 1024 * 1024), "1.0 GB");
        assert_eq!(human_size(5 * 1024 * 1024 * 1024), "5.0 GB");
        // S11: just below a unit it reads as that unit, never as "1024.0".
        assert_eq!(human_size(1024 * 1024 - 1), "1.0 MB");
        assert_eq!(human_size(1024 * 1024 * 1024 - 1), "1.0 GB");
    }

    #[test]
    fn finds_both_token_spellings() {
        let text = "a [Pasted text #1] b [Pasted text#22] [Pasted text #] [Pasted text #3 [Pasted text #4]";
        let found: Vec<_> = find_tokens(text, Kind::Pasted)
            .into_iter()
            .map(|(r, n)| (&text[r], n))
            .collect();
        assert_eq!(
            found,
            vec![
                ("[Pasted text #1]", 1),
                ("[Pasted text#22]", 22),
                ("[Pasted text #4]", 4)
            ]
        );
    }

    /// S7: a sent message's `[Image #N]` text shows as chips in the
    /// conversation, old sessions' and new ones' alike.
    #[test]
    fn history_shows_image_tokens_as_chips() {
        let text = chip_text("see [Image #1] and [Image#2], not [Image #] or [Pasted text #1]");
        assert_eq!(text, "see 🖼 #1 and 🖼 #2, not [Image #] or [Pasted text #1]");
        assert_eq!(chip_text("no images"), "no images");
    }

    #[test]
    fn removal_renumbers_later_tokens() {
        let text = "[Pasted text #1] first [Pasted text #2] second [Pasted text#3] third";
        let remove = |text: &str, n| remove_token(text, Kind::Pasted, n);
        assert_eq!(
            remove(text, 2),
            "[Pasted text #1] first second [Pasted text #2] third"
        );
        assert_eq!(
            remove(text, 1),
            "first [Pasted text #1] second [Pasted text #2] third"
        );
        assert_eq!(remove("look [Pasted text #1]", 1), "look");
        assert_eq!(remove("no tokens", 1), "no tokens");

        // Removing #1 then (the new) #1 leaves the third paste as #1.
        let once = remove(text, 1);
        assert_eq!(remove(&once, 1), "first second [Pasted text #1] third");
        // The next paste after removals is numbered by count again.
        let count = find_tokens(&remove(&once, 1), Kind::Pasted).len();
        assert_eq!(token(Kind::Pasted, count + 1), "[Pasted text #2]");
    }

    /// Every rule the shared token code has for a `[Pasted text #N]` is the
    /// one it always had.
    #[test]
    fn pasted_text_tokens_still_drive_their_pastes() {
        let text = "[Pasted text #1] a [Pasted text#2] b [Pasted text #3]";
        assert_eq!(token(Kind::Pasted, 4), "[Pasted text #4]");
        assert!(needs_lead(Some('x')) && !needs_lead(Some('\n')) && !needs_lead(None));
        let numbers: Vec<_> = find_tokens(text, Kind::Pasted)
            .into_iter()
            .map(|(r, n)| (&text[r], n))
            .collect();
        assert_eq!(
            numbers,
            vec![
                ("[Pasted text #1]", 1),
                ("[Pasted text#2]", 2),
                ("[Pasted text #3]", 3)
            ]
        );
        assert_eq!(
            remove_token(text, Kind::Pasted, 2),
            "[Pasted text #1] a b [Pasted text #2]"
        );
        assert_eq!(
            present("[Pasted text #1] [Pasted text #3]", Kind::Pasted, 3),
            vec![1, 3]
        );
        assert_eq!(
            renumber("[Pasted text #1] [Pasted text #3]", Kind::Pasted, &[1, 3]),
            "[Pasted text #1] [Pasted text #2]"
        );
        let pasted = [
            PastedText::new("alpha".into()),
            PastedText::new("beta".into()),
        ];
        assert_eq!(
            expand("B: [Pasted text #2] A:[Pasted text#1]", &pasted),
            "B: beta A:alpha"
        );
    }

    #[test]
    fn deleted_pastes_are_pruned_and_the_rest_renumbered() {
        // #2 of three was deleted from the text; #3 appears twice (copied),
        // #0 and #7 were typed and match no paste.
        let text = "[Pasted text #1] x [Pasted text #3] [Pasted text #0] [Pasted text #3] [Pasted text #7]";
        let kept = present(text, Kind::Pasted, 3);
        assert_eq!(kept, vec![1, 3]);
        assert_eq!(
            renumber(text, Kind::Pasted, &kept),
            "[Pasted text #1] x [Pasted text #2] [Pasted text #0] [Pasted text #2] [Pasted text #7]"
        );
        // The first one deleted: the others all move down.
        let text = "a [Pasted text #2] [Pasted text #3]";
        let kept = present(text, Kind::Pasted, 3);
        assert_eq!(kept, vec![2, 3]);
        assert_eq!(
            renumber(text, Kind::Pasted, &kept),
            "a [Pasted text #1] [Pasted text #2]"
        );
        // Nothing deleted: nothing to prune.
        assert_eq!(
            present("[Pasted text #2] [Pasted text #1]", Kind::Pasted, 2),
            vec![1, 2]
        );
        assert!(present("all gone", Kind::Pasted, 2).is_empty());
        assert!(present("[Pasted text #1]", Kind::Pasted, 0).is_empty());
    }

    /// Only as many notes as images it had are Pi's; the rest are its words.
    #[test]
    fn a_message_is_the_one_sent_without_the_notes_of_its_images() {
        let note = "[Image: original 3000x2000, displayed at 2000x1333. Multiply coordinates by 1.50 to map to original image.]";
        let left_out = "[Image omitted: could not be resized below the inline image size limit.]";
        let noted = format!("look\n\n{note}");
        assert!(is_sent("look", 1, "look ", 1));
        assert!(is_sent(&noted, 1, "look", 1));
        assert!(is_sent(&format!("{noted}\n{left_out}"), 1, "look", 2));
        assert!(is_sent(&format!("{noted}\n{note}"), 1, &noted, 1));
        assert!(is_sent(&noted, 0, &noted, 0));
        assert!(is_sent(note, 1, "", 1), "images alone");
        assert!(!is_sent(&noted, 0, "look", 0));
        assert!(!is_sent(&format!("{noted}\n{note}"), 1, "look", 1));
        assert!(!is_sent(&format!("look\n\n{left_out}"), 1, "look", 1));
        assert!(!is_sent("look", 1, "look", 2));
    }

    /// Two messages put together keep each attachment with its own token.
    #[test]
    fn a_message_put_after_another_is_numbered_after_it() {
        assert_eq!(
            shift(
                "[Image #1] [Image#2] [Image #3] [Pasted text #1]",
                Kind::Image,
                1..=2,
                3
            ),
            "[Image #4] [Image #5] [Image #3] [Pasted text #1]"
        );
    }

    /// S4: an image's `[Image #N]` token follows the same rules as a paste's,
    /// numbered apart from the pastes: removing image #1 renumbers the later
    /// images only, and a paste's removal leaves every image token as it was.
    #[test]
    fn image_tokens_are_numbered_apart_from_pastes() {
        assert_eq!(token(Kind::Image, 1), "[Image #1]");
        assert_eq!(token(Kind::Image, 12), "[Image #12]");
        let text = "[Pasted text #1] a [Image #1] b [Pasted text#2] [Image#2] [Image #3]";
        let found = |kind| {
            find_tokens(text, kind)
                .into_iter()
                .map(|(r, n)| (&text[r], n))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            found(Kind::Image),
            vec![("[Image #1]", 1), ("[Image#2]", 2), ("[Image #3]", 3)]
        );
        assert_eq!(
            found(Kind::Pasted),
            vec![("[Pasted text #1]", 1), ("[Pasted text#2]", 2)]
        );
        assert_eq!(
            remove_token(text, Kind::Image, 1),
            "[Pasted text #1] a b [Pasted text#2] [Image #1] [Image #2]"
        );
        assert_eq!(
            remove_token(text, Kind::Pasted, 1),
            "a [Image #1] b [Pasted text #1] [Image#2] [Image #3]"
        );
        // Image #2 deleted from the text: #3 becomes #2, the pastes stay.
        let edited = "[Pasted text #1] a [Image #1] b [Pasted text#2] [Image #3]";
        let kept = present(edited, Kind::Image, 3);
        assert_eq!(kept, vec![1, 3]);
        assert_eq!(present(edited, Kind::Pasted, 2), vec![1, 2]);
        assert_eq!(
            renumber(edited, Kind::Image, &kept),
            "[Pasted text #1] a [Image #1] b [Pasted text#2] [Image #2]"
        );
        // An image token is no paste: expanding leaves it in the text.
        let pasted = [PastedText::new("alpha".into())];
        assert_eq!(
            expand("[Image #1] [Pasted text #1]", &pasted),
            "[Image #1] alpha"
        );
    }

    #[test]
    fn expansion_puts_each_paste_verbatim_in_its_place() {
        let pasted = [
            PastedText::new("alpha\r\n  indented\n".into()),
            PastedText::new("beta [Pasted text #1] [Image #1]".into()),
        ];
        // Out of order, repeated, glued to text and inside other brackets.
        let text = "B: [Pasted text #2] A:[Pasted text#1]! again [Pasted text #1] [Image #1]";
        assert_eq!(
            expand(text, &pasted),
            "B: beta [Pasted text #1] [Image #1] A:alpha\r\n  indented\n! again alpha\r\n  indented\n [Image #1]"
        );
        // Numbers no paste has stay as typed.
        assert_eq!(
            expand("[Pasted text #0] [Pasted text #3]", &pasted),
            "[Pasted text #0] [Pasted text #3]"
        );
        assert_eq!(expand("plain", &[]), "plain");
    }

    #[test]
    fn counts_lines_with_any_line_ending() {
        assert_eq!(line_count(""), 0);
        assert_eq!(line_count("a"), 1);
        assert_eq!(line_count("a\n"), 1);
        assert_eq!(line_count("a\nb"), 2);
        assert_eq!(line_count("a\r\nb\r\n"), 2);
        assert_eq!(line_count("a\r\n\r\nb"), 3);
        assert_eq!(line_count("a\n\n\n"), 3);
    }

    #[test]
    fn long_pastes_start_at_the_thresholds() {
        let lines = |n: usize, end: &str| (1..=n).map(|i| format!("{i}{end}")).collect::<String>();
        assert!(!is_long_paste(&lines(PASTE_LINES - 1, "\n")));
        assert!(is_long_paste(&lines(PASTE_LINES, "\n")));
        assert!(is_long_paste(&lines(PASTE_LINES, "\r\n")));
        // Without the last line break it is still six lines.
        assert!(is_long_paste(lines(PASTE_LINES, "\n").trim_end()));
        // Characters, not bytes: 799 two-byte letters are short.
        assert!(!is_long_paste(&"é".repeat(PASTE_CHARS - 1)));
        assert!(is_long_paste(&"é".repeat(PASTE_CHARS)));
        assert!(!is_long_paste(&"\n".repeat(20)));
        assert!(!is_long_paste(&" ".repeat(PASTE_CHARS * 2)));
    }

    #[test]
    fn pasted_text_keeps_its_text_and_previews_its_start() {
        let text = format!("\tfn main() {{\r\n{}\n}}\n", "x".repeat(60));
        let pasted = PastedText::new(text.clone());
        assert_eq!(pasted.text, text);
        assert_eq!(pasted.lines, 3);
        assert_eq!(
            pasted.preview.as_ref(),
            format!("  fn main() {{\n{}\n}}", "x".repeat(PREVIEW_COLUMNS))
        );
        let long = (0..40).map(|i| format!("{i}\n")).collect::<String>();
        assert_eq!(PastedText::new(long).preview.lines().count(), PREVIEW_LINES);
    }
}
