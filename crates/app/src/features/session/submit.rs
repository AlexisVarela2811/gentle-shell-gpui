//! What the composer sends: `!` shell commands, built-ins and natively shown
//! commands run here, prompts with their image attachments and long pastes.

use std::collections::HashMap;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Result, anyhow};
use gpui_kit::component::input::{BufferPoint, DisplayPoint, InlineToken, Position, RopeExt as _};
use gpui_kit::component::notification::Notification;
use gpui_kit::*;
use serde_json::json;

use super::attach::{self, Beside, Tile, chip};
use super::attachments::Kind;
use super::message::{Attached, Message};
use super::state::Link;
use super::{SessionEvent, SessionView, attachments, builtins};
use crate::shared::language;
use gentle_core::commands::PiBuiltin;
use gentle_core::composer_rows;

/// How long a machine has to keep a file: up to 15 MB must reach it first, over
/// a link that may be slow. As long as one sent from the phone has (the
/// server's `FILE_DEADLINE`).
const UPLOAD_WAIT: Duration = Duration::from_secs(120);

/// What a `!` shell command still carrying a file or an image is told: no
/// shell answer would show the attachment.
const SHELL_ATTACHMENTS: &str = "session.submit.shell_attachments";

/// What follows a model's name when it takes no image input.
const IMAGES_REFUSED: &str = "session.submit.images_refused";

/// What a model that takes no image input is told when images wait beside the
/// text: its name, then [`IMAGES_REFUSED`].
fn image_warning(model: &str, refused: &str) -> String {
    format!("{model} {refused}")
}

/// A command as typed, then what the app says about it (`key`, its text
/// following the command: `/name <what the app says>`).
fn command_note(name: &str, key: &'static str, cx: &App) -> String {
    format!("/{name} {}", language::text(cx, key))
}

/// A native command refused for its arguments: the words around the command
/// as typed.
fn no_arguments(name: &str, cx: &App) -> String {
    format!(
        "{prefix} /{name} {suffix}",
        prefix = language::text(cx, "session.submit.no_arguments.prefix"),
        suffix = language::text(cx, "session.submit.no_arguments.suffix"),
    )
}

/// The shell command in what follows a message's first `!`, and whether its
/// output stays out of context. Pi's TUI convention: `!cmd` shares it, `!!cmd`
/// does not. `None` without a command.
pub(super) fn shell_command(text: &str) -> Option<(&str, bool)> {
    let (command, exclude) = match text.strip_prefix('!') {
        Some(rest) => (rest.trim(), true),
        None => (text.trim(), false),
    };
    (!command.is_empty()).then_some((command, exclude))
}

impl SessionView {
    /// Enter, and the strip's send button: what the composer would send. The
    /// user's own attachments are judged first, then the disk (off the UI
    /// thread), then the backend.
    pub(super) fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.fork_pending {
            let waiting = language::text(cx, "session.submit.fork_pending");
            self.note(waiting, cx);
            return;
        }
        if self.waits_for_upload(window, cx) {
            return;
        }
        // A send while recording cuts the transcription: the recognized text
        // commits over the provisional region and submits once its decode
        // lands. A second send while the cut awaits starts nothing.
        if self.dictating() {
            self.voice_send_cut(cx);
            return;
        }
        if self.voice_send_pending {
            return;
        }
        let typed = self.composer.read(cx).value().trim().to_string();
        if self.pasted.is_empty()
            && let Some((name, _)) = builtins::split_command(&typed)
            && self.command_pending(name)
        {
            let soon = command_note(name, "session.submit.coming_soon", cx);
            self.note(soon, cx);
            return;
        }
        // Refuse invalid native commands before clearing or recording the draft.
        if self.pasted.is_empty()
            && let Some((name, args)) = builtins::split_command(&typed)
            && matches!(name, "history" | "gentle:customize")
            && !args.is_empty()
        {
            let refusal = no_arguments(name, cx);
            self.note(refusal, cx);
            return;
        }
        // Opening a screen clears the composer: only when it holds the
        // command alone, as `send` intercepts, so no paste, image or file
        // is dropped with its token or left without one.
        let alone = self.pasted.is_empty() && self.attachments.is_empty() && self.files.is_empty();
        if alone
            && let Some((name, _)) = builtins::split_command(&typed)
            && matches!(name, "bug" | "gentle:music")
            && self.runs_command(name)
        {
            self.open_screen_command(typed.trim_start_matches('/'), window, cx);
            return;
        }
        if alone
            && let Some((name, "")) = builtins::split_command(&typed)
            && self.runs_command(name)
            && matches!(
                name,
                "model"
                    | "thinking"
                    | "settings"
                    | "resume"
                    | "login"
                    | "logout"
                    | "session"
                    | "fork"
                    | "hotkeys"
                    | "changelog"
                    | "bug"
                    | "gentle:customize"
                    | "history"
                    | "gentle:persona"
                    | "gentle:status"
                    | "gentle:mode"
                    | "gentle:yolo"
                    | "gentle:review-mode"
            )
        {
            self.open_screen_command(name, window, cx);
            return;
        }
        // Told apart as typed: a paste that starts with `!` or `/` is
        // content, not a command.
        let shell = typed.starts_with('!');
        let text = attachments::expand(&typed, &self.pasted);
        let images = !shell && !self.attachments.is_empty();
        let files = !shell && !self.files.is_empty();
        if text.is_empty() && !images && !files {
            return;
        }
        if shell && (!self.attachments.is_empty() || !self.files.is_empty()) {
            // A shell command carries no attachments; nothing would show them.
            let message = language::text(cx, SHELL_ATTACHMENTS);
            self.warn(message, window, cx);
            return;
        }
        if images && let Some(model) = self.no_image_model() {
            let message = image_warning(model, &language::text(cx, IMAGES_REFUSED));
            self.warn(message, window, cx);
            return;
        }
        // An attached file is checked against the disk first, off the UI
        // thread: a path on an unresponsive mount must not stall this frame.
        if files {
            self.check_files_then_send(window, cx);
        } else {
            self.send(window, cx);
        }
    }

    /// Ask the disk, on the background executor, whether the attached files
    /// are still there, then send (or warn and leave everything as it is):
    /// the text and the tiles stay untouched until the check passes. What the
    /// press would send is remembered ([`Draft`]), so an answer that lands
    /// after the composer changed — a tile removed, a word typed, an image
    /// attached, another file dropped — sends nothing: that press is over and
    /// another Enter starts the check again. A second Enter while the check
    /// is in flight starts nothing, so one press sends once.
    fn check_files_then_send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.checking_files {
            return;
        }
        let asked = self.draft(cx);
        self.checking_files = true;
        let paths: Vec<PathBuf> = asked.files.iter().map(|file| file.path.clone()).collect();
        let check = cx.background_executor().spawn(async move {
            paths
                .into_iter()
                .map(|path| {
                    let there = path.is_file();
                    (path, there)
                })
                .collect::<HashMap<PathBuf, bool>>()
        });
        cx.spawn_in(window, async move |this, cx| {
            let there = check.await;
            let _ = this.update_in(cx, |this, window, cx| {
                // Every answer clears the flag before it decides, so no path
                // leaves it set and the next Enter can ask the disk again.
                this.checking_files = false;
                // The guards `submit` ran before the check, judged here on
                // what the composer holds now: the snapshot is the one the
                // check asked about, so its paths are the ones it answered
                // for, and a path it never saw never counts as gone.
                let now = this.draft(cx);
                let no_image_model = this.no_image_model().map(str::to_string);
                let ready = this.link().is_some();
                let exists = |path: &Path| there.get(path).copied().unwrap_or(true);
                let wording = Wording {
                    shell: language::text(cx, SHELL_ATTACHMENTS),
                    images: language::text(cx, IMAGES_REFUSED),
                };
                match after_check(
                    &asked,
                    &now,
                    exists,
                    no_image_model.as_deref(),
                    ready,
                    &wording,
                ) {
                    // One dropped since the press isn't in either draft.
                    AfterCheck::Send if this.waits_for_upload(window, cx) => {}
                    AfterCheck::Send => this.send(window, cx),
                    AfterCheck::Warn(message) => this.warn(message, window, cx),
                    AfterCheck::Abort => {}
                }
            });
        })
        .detach();
    }

    /// Whether a file of this conversation still uploads, which a message
    /// would go without; the user is told so.
    fn waits_for_upload(&self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let waits = self.uploading.contains(&self.conversation());
        if waits {
            let why = language::text(cx, "session.submit.uploading")
                .replace("{machine}", self.remote_machine().unwrap_or_default());
            self.warn(why, window, cx);
        }
        waits
    }

    /// What the composer holds right now, as [`after_check`] reads it.
    fn draft(&self, cx: &App) -> Draft {
        Draft {
            typed: self.composer.read(cx).value().trim().to_string(),
            pasted: self
                .pasted
                .iter()
                .map(|pasted| pasted.text.clone())
                .collect(),
            images: self.attachments.iter().map(|image| image.key).collect(),
            files: self.files.clone(),
        }
    }

    /// The current model's name when it takes no image input: what the image
    /// guard warns with.
    fn no_image_model(&self) -> Option<&str> {
        self.models
            .current
            .as_ref()
            .filter(|model| !model.images)
            .map(|model| model.name.as_str())
    }

    /// Send what the composer holds, once nothing refuses it: `!` shell
    /// commands, built-ins and natively shown commands run here, prompts with
    /// their attachments go to the agent. Reads the composer again, so what it
    /// sends is what is on screen, which [`after_check`] guarantees is what the
    /// press asked for.
    fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // An edit of a queued message waits for `clear_queue`: a send now
        // could queue ahead of the messages it queues again, so the draft
        // stays, unsent, for another Enter once the edit is done.
        if self.edit_waiting() {
            return;
        }
        let written = self.composer.read(cx).value().to_string();
        let typed = written.trim();
        let shell = typed.starts_with('!');
        let text = attachments::expand(typed, &self.pasted);
        if self.link().is_none() {
            return;
        }
        self.composer
            .update(cx, |state, cx| state.set_value("", window, cx));
        self.prompt_history.record(&text);
        let pasted = std::mem::take(&mut self.pasted);
        self.list.scroll_to_end();

        if let Some(command) = text.strip_prefix('!').filter(|_| shell) {
            self.run_shell(command, cx);
            cx.notify();
            return;
        }

        if self.attachments.is_empty()
            && self.files.is_empty()
            && pasted.is_empty()
            && self.intercept(&text, cx)
        {
            cx.notify();
            return;
        }

        let attached = Attached {
            pasted,
            images: std::mem::take(&mut self.attachments),
            files: std::mem::take(&mut self.files),
        };
        let draft = Message::new(written, attached);
        // What the prompt says: the text, then where the agent reads the files.
        let message = self.prompt_message(&text, &draft.attached.files);
        self.send_prompt_with(message, draft, cx);
        cx.notify();
    }

    /// What the prompt's `message` says: the text, then the attached files as
    /// this tab's backend reads their paths (in WSL, `C:\Users\x\a.pdf` is
    /// `/mnt/c/Users/x/a.pdf`).
    pub(super) fn prompt_message(&self, text: &str, files: &[attachments::AttachedFile]) -> String {
        attachments::with_files(text, files, &self.cwd, self.runs_on.as_ref())
    }

    /// Text from outside the composer (`-p`, a later launch's prompt): runs
    /// the way typing it would, `!` shell commands included.
    pub(super) fn run_text(&mut self, text: String, cx: &mut Context<Self>) {
        match text.trim().strip_prefix('!') {
            Some(command) => {
                self.run_shell(command, cx);
                cx.notify();
            }
            None => self.run_prompt(text, cx),
        }
    }

    /// Why this session can't take what goes with `message`, as far as is known
    /// without the disk: what [`Self::submit`] refuses, and a file it couldn't
    /// name to its agent.
    pub(super) fn unfit(&self, message: &Message, cx: &App) -> Option<String> {
        let Attached { images, files, .. } = &message.attached;
        if message.text.starts_with('!') {
            let carries = !images.is_empty() || !files.is_empty();
            return carries.then(|| language::text(cx, SHELL_ATTACHMENTS));
        }
        if !images.is_empty()
            && let Some(model) = self.no_image_model()
        {
            return Some(image_warning(model, &language::text(cx, IMAGES_REFUSED)));
        }
        let unprintable = files.iter().filter_map(|file| {
            attachments::unprintable(&file.path, &self.cwd, self.runs_on.as_ref())
        });
        attachments::rejection_warning(&unprintable.collect::<Vec<_>>())
    }

    /// Send `message` as [`Self::send`] does the composer's, telling what
    /// became of it ([`SessionEvent::Settled`]): at once when nothing went to
    /// the agent.
    pub(super) fn run_from_outside(&mut self, message: Message, cx: &mut Context<Self>) {
        self.from_outside = Some(message.clone());
        let text = message.words();
        // Told apart as written: a paste that starts with `!` or `/` is no
        // command.
        let shell = message.text.trim_start().starts_with('!');
        let Attached {
            images,
            files,
            pasted,
        } = &message.attached;
        if shell || (images.is_empty() && files.is_empty() && pasted.is_empty()) {
            self.run_text(text, cx);
        } else {
            self.send_prompt_with(self.prompt_message(&text, files), message, cx);
            cx.notify();
        }
        if let Some(message) = self.from_outside.take() {
            cx.emit(SessionEvent::Settled {
                message,
                refused: None,
            });
        }
    }

    /// `command` is what follows the first `!`.
    fn run_shell(&mut self, command: &str, cx: &mut Context<Self>) {
        let Some((command, exclude)) = shell_command(command) else {
            return;
        };
        if let Some(agent) = self.agent {
            let why = language::text(cx, "session.agent.no_shell")
                .replace("{agent}", &language::provider_name(cx, agent.provider()));
            if let Some(message) = self.from_outside.take() {
                let refused = Some(super::command_center::Refused::Unfit(why));
                cx.emit(SessionEvent::Settled { message, refused });
            } else {
                self.note(why, cx);
            }
            return;
        }
        let outside = self.from_outside.take();
        let command = command.to_string();
        let index = self.live_transcript().start_shell(command.clone());
        self.active_shell = Some(index);
        self.request(
            json!({"type": "bash", "command": command, "excludeFromContext": exclude}),
            cx,
            move |this, result, cx| {
                if let Some(message) = outside {
                    let refused = this.refused(&result, cx);
                    cx.emit(SessionEvent::Settled { message, refused });
                }
                this.active_shell = None;
                match result {
                    Ok(data) => this.live_transcript().finish_shell(
                        index,
                        data["exitCode"].as_i64(),
                        data["output"].as_str().map(str::to_string),
                    ),
                    Err(error) => {
                        let error = format!("{error:#}");
                        this.live_transcript().reject_shell(index, error)
                    }
                }
                this.bound_live_history(cx);
            },
        );
    }

    /// Run a slash command the way typing it would: built-ins and natively
    /// shown commands run here, the rest goes to Pi.
    pub fn run_prompt(&mut self, text: String, cx: &mut Context<Self>) {
        if self.fork_pending {
            let waiting = language::text(cx, "session.submit.fork_pending");
            self.note(waiting, cx);
            return;
        }
        if !self.intercept(&text, cx) {
            self.send_prompt(text, cx);
        }
        cx.notify();
    }

    /// Run `text` here instead of sending it when it is a Pi built-in or a
    /// Gentle Shell command the app shows natively; false: send it.
    fn intercept(&mut self, text: &str, cx: &mut Context<Self>) -> bool {
        if let Some((name, args)) = builtins::split_command(text)
            && matches!(name, "history" | "gentle:customize")
            && !args.is_empty()
        {
            let refusal = no_arguments(name, cx);
            self.note(refusal, cx);
            return true;
        }
        if let Some((name, _)) = builtins::split_command(text)
            && !self.runs_command(name)
        {
            return self.refuse_command(name, cx);
        }
        match builtins::classify(text) {
            builtins::Submit::Builtin(builtin) => {
                self.run_builtin(builtin, cx);
                true
            }
            builtins::Submit::Open(screen) => {
                if screen == gentle_core::commands::Screen::Music
                    && let Some((_, args)) = builtins::split_command(text)
                    && !args.is_empty()
                {
                    cx.emit(SessionEvent::MusicCommand(args.to_string()));
                } else if screen == gentle_core::commands::Screen::Bug
                    && let Some((_, hint)) = builtins::split_command(text)
                    && !hint.is_empty()
                {
                    cx.emit(SessionEvent::BugReport(hint.to_string()));
                } else {
                    cx.emit(SessionEvent::OpenScreen(screen));
                }
                true
            }
            builtins::Submit::Prompt => self.intercept_pi_builtin(text, cx),
        }
    }

    /// Whether the app runs its own command `name` in this tab: with another
    /// agent, only those that don't need Gentle Shell.
    fn runs_command(&self, name: &str) -> bool {
        self.agent.is_none() || gentle_core::commands::works_with_any_agent(name)
    }

    /// `/name` in another agent's tab, which the app doesn't run there: false
    /// sends it to the agent, for its own commands and those nobody knows. One
    /// of Gentle Shell's never goes as a prompt: the tab says it isn't here.
    fn refuse_command(&mut self, name: &str, cx: &mut Context<Self>) -> bool {
        // Any agent starts another conversation, by its own RPC.
        if name == "new" {
            self.replace_session(json!({"type": "new_session"}), cx);
            return true;
        }
        let gentle = name.starts_with("gentle:");
        let own = self.commands.iter().any(|(command, _)| command == name);
        let known = gentle
            || name == "clone"
            || builtins::description_key(name).is_some()
            || gentle_core::commands::route(name).is_some();
        let Some(agent) = self.agent.filter(|_| known && (gentle || !own)) else {
            return false;
        };
        let says = language::text(cx, "session.agent.no_command")
            .replace("{command}", &format!("/{name}"))
            .replace("{agent}", &language::provider_name(cx, agent.provider()));
        self.note(says, cx);
        true
    }

    /// A Pi built-in the session feed lists (none on a Shell without it):
    /// Pi does not run them over RPC, where the text would reach the model,
    /// so `/new` and `/clone` go through their RPC commands and the rest
    /// say where they work instead of being sent.
    fn intercept_pi_builtin(&mut self, text: &str, cx: &mut Context<Self>) -> bool {
        let Some((name, _)) = builtins::split_command(text) else {
            return false;
        };
        if self.command_pending(name) {
            let soon = command_note(name, "session.submit.coming_soon", cx);
            self.note(soon, cx);
            return true;
        }
        let Some(command) = self
            .desktop
            .sections()
            .pi_commands()
            .into_iter()
            .find(|command| command.name == name)
        else {
            return false;
        };
        match gentle_core::commands::pi_builtin(&command) {
            PiBuiltin::NewSession => self.replace_session(json!({"type": "new_session"}), cx),
            PiBuiltin::Clone => self.replace_session(json!({"type": "clone"}), cx),
            PiBuiltin::Elsewhere { terminal: true } => {
                let message = command_note(name, "session.submit.terminal_only", cx);
                self.note(message, cx);
            }
            PiBuiltin::Elsewhere { terminal: false } => {
                let message = command_note(name, "session.submit.not_in_app", cx);
                self.note(message, cx);
            }
        }
        true
    }

    /// `/web <url>`: show a page in the in-app browser instead of sending the
    /// command to Gentle Shell.
    fn open_web(&mut self, url: String, cx: &mut Context<Self>) {
        let url = url.trim();
        if url.is_empty() {
            let usage = language::text(cx, "session.submit.usage");
            self.note(format!("{usage} /web <url>"), cx);
        } else if !(url.starts_with("http://") || url.starts_with("https://")) {
            let message = language::text(cx, "session.submit.web_schemes");
            self.note(message, cx);
        } else {
            cx.emit(SessionEvent::OpenWeb(url.to_string()));
        }
    }

    fn run_builtin(&mut self, builtin: builtins::Builtin, cx: &mut Context<Self>) {
        match builtin {
            builtins::Builtin::Compact(instructions) => self.compact(instructions, cx),
            builtins::Builtin::Name(name) if name.trim().is_empty() => {
                let text = match &self.session_name {
                    Some(name) => format!(
                        "{prefix} \u{201c}{name}\u{201d}. {suffix}",
                        prefix = language::text(cx, "session.submit.named.prefix"),
                        suffix = language::text(cx, "session.submit.named.suffix"),
                    ),
                    None => language::text(cx, "session.submit.no_name"),
                };
                self.note(text, cx);
            }
            builtins::Builtin::Name(name) => self.rename(name, cx),
            builtins::Builtin::Copy => self.copy_last_answer(cx),
            builtins::Builtin::Export(path) => self.export_html(path, cx),
            builtins::Builtin::Reload => self.reload(cx),
            builtins::Builtin::Web(url) => self.open_web(url, cx),
            builtins::Builtin::UiTemplate(name) => self.ui_template(&name, cx),
            // The pane's own ×: the same close, with its confirmations and
            // its undo window.
            builtins::Builtin::Exit => cx.emit(SessionEvent::CloseRequested),
        }
    }

    /// `/name ` in the composer, cursor at its end.
    pub(super) fn insert_command(
        &mut self,
        name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let text = format!("/{name} ");
        let column = text.chars().map(char::len_utf16).sum::<usize>() as u32;
        self.composer.update(cx, |state, cx| {
            state.set_value(text, window, cx);
            state.set_cursor_position(Position::new(0, column), window, cx);
            state.focus(window, cx);
        });
        // The whole text was replaced: no paste's token is left in it.
        self.pasted.clear();
    }

    /// A `/` menu row with a native screen, picked: the screen opens on this
    /// one press, and the command leaves the composer as a sent one does. It
    /// never becomes a prompt — not even with a file or an image waiting
    /// beside the text: the person asked for the screen, not the model.
    pub(super) fn open_screen_command(
        &mut self,
        name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let text = format!("/{name}");
        self.composer
            .update(cx, |state, cx| state.set_value("", window, cx));
        self.prompt_history.record(&text);
        self.pasted.clear();
        self.intercept(&text, cx);
        cx.notify();
    }

    /// The reference a picked skill leaves in the composer: `/skill:name` as
    /// one inline token, marked in the theme's accent (see the composer's
    /// token renderer), a space after it and the caret there, ready for the
    /// instructions that follow. The text is the command itself, so sending
    /// the prompt invokes the skill; a skill opens nothing, so nothing is
    /// opened or sent here. Only the `/query` at the caret is replaced; a query
    /// gone from the caret (or no longer naming the row) picks nothing.
    pub(super) fn insert_skill_reference(
        &mut self,
        name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let state = self.composer.read(cx);
        let (text, cursor) = (state.value().to_string(), state.cursor());
        let Some(query) = slash_query_at(&text, cursor) else {
            return;
        };
        // The menu matched the row from that query with `contains`: stale now?
        if !name.contains(&text[query.start + 1..query.end]) {
            return;
        }
        let mut reference = format!("/{name}");
        // The space after it is the one already there, when there is one.
        if !text[query.end..].starts_with(char::is_whitespace) {
            reference.push(' ');
        }
        let caret = query.start + reference.len();
        let text = format!("{}{reference}{}", &text[..query.start], &text[query.end..]);
        self.set_composer_text(text, caret, window, cx);
        self.composer
            .update(cx, |state, cx| state.focus(window, cx));
    }

    /// The composer and what waits beside its text.
    fn beside(&mut self) -> Beside<'_> {
        Beside {
            input: &self.composer,
            images: &mut self.attachments,
            files: &mut self.files,
            pasted: &mut self.pasted,
        }
    }

    /// Attach what was dropped, pasted or picked ([`Beside::attach`]) and warn
    /// about the rest.
    pub(super) fn attach(
        &mut self,
        loaded: Vec<Result<attachments::Loaded, attachments::Rejection>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.attach_with_warnings(loaded, Vec::new(), window, cx);
        self.composer
            .update(cx, |state, cx| state.focus(window, cx));
    }

    /// [`Self::attach`], with localized failures from a remote upload shown
    /// in the same warning, and the keyboard left where it is.
    fn attach_with_warnings(
        &mut self,
        loaded: Vec<Result<attachments::Loaded, attachments::Rejection>>,
        extra_warnings: Vec<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let refused = self.beside().attach(loaded, window, cx);
        let mut warnings = Vec::from_iter(refused);
        warnings.extend(extra_warnings);
        if !warnings.is_empty() {
            self.warn(warnings.join("\n"), window, cx);
        }
        cx.notify();
    }

    /// Read dropped or picked files off the UI thread, then attach them.
    pub(super) fn attach_paths(
        &mut self,
        paths: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if paths.is_empty() {
            return;
        }
        if self.is_remote() {
            self.attach_remote_paths(paths, window, cx);
            return;
        }
        // The prompt's naming of the files decides what a path may carry (a
        // folder above them that it never names can't stop the attach), and
        // the prompt names them as the tab's backend reads them.
        let cwd = self.cwd.clone();
        let backend = self.runs_on.clone();
        attach::read(
            move || {
                paths
                    .iter()
                    .map(|path| attachments::load_path(path, &cwd, backend.as_ref()))
                    .collect()
            },
            Self::attach,
            window,
            cx,
        );
    }

    /// Upload files dropped on a remote tab to its host through `save_file`,
    /// then attach the absolute host paths it returns. Nothing local is ever
    /// attached, and a refused or failed upload warns in the interface
    /// language instead. The keyboard goes to the composer now: by the end
    /// the user may be elsewhere, or the tab on another conversation, which
    /// doesn't get the files.
    fn attach_remote_paths(
        &mut self,
        paths: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let cwd = self.cwd.clone();
        let backend = self.runs_on.clone();
        let machine = self.remote_machine().unwrap_or_default().to_string();
        let silent = language::text(cx, "session.attachments.remote_silent");
        let conversation = self.conversation();
        self.uploading.push(conversation);
        self.composer
            .update(cx, |state, cx| state.focus(window, cx));
        cx.spawn_in(window, async move |this, cx| {
            // Each with the name of its file.
            let mut loaded = Vec::new();
            let mut errors = Vec::new();
            for path in paths {
                let called = attachments::file_name(&path);
                // Read when its turn comes: they don't all wait in memory.
                let (cwd, backend) = (cwd.clone(), backend.clone());
                let prepared = cx.background_executor().spawn(async move {
                    attachments::prepare_remote(&path, &cwd, backend.as_ref())
                });
                let prepared = match prepared.await {
                    Ok(prepared) => prepared,
                    Err(rejection) => {
                        loaded.push((called, Err(rejection)));
                        continue;
                    }
                };
                match prepared {
                    attachments::RemotePrepared::Loaded(item) => loaded.push((called, Ok(item))),
                    attachments::RemotePrepared::TooLarge { name } => {
                        errors.push(attachments::RemoteError::TooLarge { name })
                    }
                    attachments::RemotePrepared::Upload {
                        name,
                        bytes,
                        command,
                    } => {
                        let Ok(link) = this.update(cx, |this, _| this.link()) else {
                            return;
                        };
                        let Some(Link::Remote(session)) = link else {
                            errors.push(attachments::RemoteError::NotConnected { name });
                            continue;
                        };
                        // Megabytes to write out: not on the UI thread. Only
                        // the answer is kept, so a tab that closes still
                        // lets go of its session.
                        let answer = cx.background_executor().spawn(async move {
                            let answer = session.request(command);
                            drop(session);
                            answer.await
                        });
                        let deadline = cx.background_executor().timer(UPLOAD_WAIT);
                        let too_long = async {
                            deadline.await;
                            Err(anyhow!(silent.clone()))
                        };
                        match smol::future::or(answer, too_long).await {
                            Ok(response) => match response.data["path"]
                                .as_str()
                                .filter(|path| !path.is_empty())
                            {
                                Some(path) => {
                                    let path = PathBuf::from(path);
                                    let file = attachments::AttachedFile {
                                        name,
                                        canonical: path.clone(),
                                        path,
                                        bytes,
                                        remote: Some(machine.clone()),
                                    };
                                    loaded.push((called, Ok(attachments::Loaded::File(file))));
                                }
                                None => errors.push(attachments::RemoteError::MissingPath { name }),
                            },
                            Err(error) => errors.push(attachments::RemoteError::Failed {
                                name,
                                error: format!("{error:#}"),
                            }),
                        }
                    }
                }
            }
            let _ = this.update_in(cx, |this, window, cx| {
                if let Some(at) = this.uploading.iter().position(|of| *of == conversation) {
                    this.uploading.swap_remove(at);
                }
                let moved_on = this.conversation() != conversation;
                let mut kept = Vec::new();
                for (name, item) in loaded {
                    match item {
                        Ok(_) if moved_on => {
                            errors.push(attachments::RemoteError::MovedOn { name })
                        }
                        item => kept.push(item),
                    }
                }
                let warnings = errors
                    .into_iter()
                    .map(|error| error.warning(cx, &machine))
                    .collect();
                this.attach_with_warnings(kept, warnings, window, cx);
            });
        })
        .detach();
    }

    /// The composer's paste hook: clipboard images and copied files become
    /// attachments (a copied folder is refused, as when dropped), and so does
    /// long text ([`Beside::paste_text`]); anything else pastes as text.
    pub(super) fn paste_clipboard(
        &mut self,
        item: &ClipboardItem,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some((images, paths)) = attach::copied(item) else {
            return item
                .text()
                .is_some_and(|text| self.paste_text(text, window, cx));
        };
        if !images.is_empty() {
            attach::read_copied(images, Self::attach, window, cx);
        }
        self.attach_paths(paths, window, cx);
        true
    }

    fn paste_text(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let kept = self.beside().paste_text(text, window, cx);
        if kept {
            self.composer
                .update(cx, |state, cx| state.focus(window, cx));
            cx.notify();
        }
        kept
    }

    /// Commit the finished decode into the draft: over the provisional
    /// region while voice owns it, else at the cursor. A long transcript
    /// keeps the paste path's chip semantics. Returns whether text was
    /// committed; an empty outcome removes the provisional and notifies.
    /// Never sends by itself — the caller decides.
    pub(super) fn commit_dictation(
        &mut self,
        text: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if text.is_empty() {
            self.voice_remove_provisional(window, cx);
            let note = language::text(cx, "session.voice.error.no_speech");
            self.toast(Notification::warning(note), cx);
            return false;
        }
        self.voice_writing = true;
        if attachments::is_long_paste(&text) {
            if let Some(region) = self.voice_provisional.take(&self.composer, cx) {
                // The chip replaces exactly the region voice owned.
                self.pasted.push(attachments::PastedText::new(text));
                let n = self.pasted.len();
                self.composer.update(cx, |state, cx| {
                    state.set_selected_range(region, cx);
                    if state
                        .replace_with_token(chip(Kind::Pasted, n), window, cx)
                        .is_err()
                    {
                        state.replace(attachments::token(Kind::Pasted, n), window, cx);
                    }
                    state.insert(" ", window, cx);
                });
            } else {
                self.paste_text(text, window, cx);
            }
        } else {
            self.voice_provisional
                .confirm(&self.composer, text, window, cx);
        }
        self.voice_done_writing(cx);
        cx.notify();
        true
    }

    /// Write a live partial into the draft: the first inserts at the cursor
    /// and starts the provisional region; each later one replaces exactly
    /// that region. A region the user edited into is detached, never
    /// clobbered: the partial inserts at the cursor instead.
    pub(super) fn voice_write_partial(
        &mut self,
        text: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.voice_writing = true;
        self.voice_provisional
            .write(&self.composer, text, window, cx);
        self.voice_done_writing(cx);
        cx.notify();
    }

    /// Remove the provisional region from the draft, leaving every other
    /// byte as it was. A detached or mismatched region is left as-is.
    pub(super) fn voice_remove_provisional(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.voice_writing = true;
        let removed = self.voice_provisional.remove(&self.composer, window, cx);
        self.voice_writing = false;
        if removed {
            self.voice_done_writing(cx);
            cx.notify();
        }
    }

    /// The 📎 button: pick files or images.
    pub(super) fn pick_attachments(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        attach::pick(Self::attach_paths, window, cx);
    }

    /// Drop file `index` (0-based) from the strip; the text stays as typed.
    pub(super) fn remove_file(&mut self, index: usize, cx: &mut Context<Self>) {
        self.beside().remove(Tile::File(index), cx);
        cx.notify();
    }

    /// Drop pasted text `index` (0-based) and its token; later ones shift down.
    pub(super) fn remove_pasted(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.remove_with_token(Tile::Pasted(index), window, cx);
    }

    /// Drop what a tile of the strip shows.
    pub(super) fn remove_tile(&mut self, tile: Tile, window: &mut Window, cx: &mut Context<Self>) {
        match tile {
            Tile::File(index) => self.remove_file(index, cx),
            Tile::Pasted(index) => self.remove_pasted(index, window, cx),
            Tile::Image(_) => self.remove_with_token(tile, window, cx),
        }
    }

    fn remove_with_token(&mut self, tile: Tile, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = self.beside().remove(tile, cx) {
            let end = text.len();
            self.set_composer_text(text, end, window, cx);
            cx.notify();
        }
    }

    /// After an edit: what lost its token goes ([`Beside::sync`]).
    pub(super) fn sync_tokens(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((text, cursor)) = self.beside().sync(cx) {
            self.set_composer_text(text, cursor, window, cx);
            cx.notify();
        }
    }

    /// Put `text` in the composer with the pastes' and images' tokens as
    /// chips, the known skills' references marked and the cursor at byte
    /// `cursor`. Setting the value clears the undo history, so undo can't
    /// bring back the token of a paste or an image that is gone.
    pub(super) fn set_composer_text(
        &mut self,
        text: String,
        cursor: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A skill's reference keeps its marking through a rebuild (a paste
        // card removed, a prompt recalled): the command is still the one the
        // prompt invokes.
        let references = self.skill_references(&text);
        let position = position_at(&text, cursor);
        let content = self.beside().content(&text, references);
        self.composer.update(cx, |state, cx| {
            state.set_value(content, window, cx);
            state.set_cursor_position(position, window, cx);
        });
    }

    /// Put `draft` in the composer ahead of what it holds, a blank line apart,
    /// with the cursor at the end. Nothing of either goes: the tokens of what
    /// was there move past the draft's, so each keeps its attachment.
    pub(super) fn put_ahead(
        &mut self,
        draft: Message,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (mut ahead, draft) = (draft.text, draft.attached);
        let mut behind = self.composer.read(cx).value().to_string();
        for (kind, added, waiting) in [
            (Kind::Pasted, draft.pasted.len(), self.pasted.len()),
            (Kind::Image, draft.images.len(), self.attachments.len()),
        ] {
            // A number typed past the draft's own attachments stands for
            // none, here either.
            ahead = attachments::shift(&ahead, kind, added + 1.., waiting);
            behind = attachments::shift(&behind, kind, 1.., added);
        }
        self.pasted.splice(0..0, draft.pasted);
        self.attachments.splice(0..0, draft.images);
        // One file is one tile, as when it is attached.
        let again = |file: &attachments::AttachedFile| {
            draft.files.iter().any(|f| f.canonical == file.canonical)
        };
        self.files.retain(|file| !again(file));
        self.files.splice(0..0, draft.files);
        let text = [ahead, behind]
            .into_iter()
            .filter(|part| !part.trim().is_empty())
            .collect::<Vec<_>>()
            .join("\n\n");
        let end = text.len();
        self.set_composer_text(text, end, window, cx);
        cx.notify();
    }

    /// The known skills' references in `text`, each with the token marking it:
    /// a `/skill:name` that this tab's backend lists as a skill, alone between
    /// whitespace (or the ends of the text). A command that only looks like
    /// one — a name no skill has, a longer name, one glued to the word before
    /// it — is left as plain text, as is one for an unknown skill.
    fn skill_references(&self, text: &str) -> Vec<(Range<usize>, InlineToken)> {
        let skills: Vec<String> = self
            .commands()
            .into_iter()
            .map(|command| format!("/{}", command.name))
            .filter(|command| command.starts_with("/skill:"))
            .collect();
        if skills.is_empty() {
            return Vec::new();
        }
        let mut references = Vec::new();
        for (start, _) in text.match_indices("/skill:") {
            if text[..start]
                .chars()
                .next_back()
                .is_some_and(|before| !before.is_whitespace())
            {
                continue;
            }
            let rest = &text[start..];
            let end = start + rest.find(char::is_whitespace).unwrap_or(rest.len());
            let command = &text[start..end];
            if skills.iter().any(|skill| skill == command) {
                references.push((start..end, skill_reference(command)));
            }
        }
        references
    }

    /// ↑ on the composer's first visual row recalls the prompt sent before,
    /// newest first; ↓ on its last visual row walks back toward the newest,
    /// then to the draft that was being written. Nothing is sent. A draft
    /// that wraps by width has several visual rows on one logical line: the
    /// rows in between move the cursor as usual, the `/` menu keeps its ↑/↓
    /// until history is entered, and a composer holding long pastes or images
    /// is left alone (a recalled prompt would drop their tokens). Files wait
    /// beside the text, not in it, so they stay attached.
    pub(in crate::features::session) fn history_key(
        &mut self,
        keystroke: &Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let m = &keystroke.modifiers;
        if m.platform || m.control || m.alt || m.shift {
            return false;
        }
        let up = match keystroke.key.as_str() {
            "up" => true,
            "down" => false,
            _ => return false,
        };
        if !self.composer.focus_handle(cx).is_focused(window)
            || !self.pasted.is_empty()
            || !self.attachments.is_empty()
        {
            return false;
        }
        let (text, row, rows) = {
            let state = self.composer.read(cx);
            let map = state.display_map();
            let point = state.text().offset_to_point(state.cursor());
            let at = BufferPoint::new(point.row, point.column);
            let mut row = map.buffer_pos_to_display_pos(at).row;
            // A soft-wrap boundary is one offset shared by the end of one
            // visual row and the start of the next; the map opens the next
            // row. The painted caret says which side the user sees, when it
            // sits on either of the two.
            if row > 0
                && map.display_pos_to_buffer_pos(DisplayPoint::new(row, 0)) == at
                && map.display_pos_to_buffer_pos(DisplayPoint::new(row - 1, state.text().len()))
                    == at
            {
                let painted = state.cursor_layout().zip(state.text_bounds()).and_then(
                    |((caret, line_height), text)| {
                        composer_rows::row_from_bounds(
                            f32::from(caret.top()),
                            f32::from(text.top()),
                            f32::from(line_height),
                        )
                    },
                );
                row = composer_rows::wrap_boundary_row(row, painted);
            }
            (state.value().to_string(), row, map.display_row_count())
        };
        let browsing = self.prompt_history.browsing();
        if !browsing && self.slash_menu_open(cx) {
            return false;
        }
        let recalled = if up {
            if !composer_rows::permits_recall(row, rows, true, browsing) {
                return false;
            }
            self.prompt_history.older(&text)
        } else {
            if !composer_rows::permits_recall(row, rows, false, browsing) {
                return false;
            }
            self.prompt_history.newer()
        };
        let Some(recalled) = recalled.map(str::to_string) else {
            // At the oldest prompt ↑ stays put; with no history it's the
            // composer's own.
            return browsing;
        };
        let end = recalled.len();
        self.set_composer_text(recalled, end, window, cx);
        cx.notify();
        true
    }
}

/// What the composer would send, as the disk check's decision reads it: the
/// text as typed (a leading `!` makes it a shell command), the pastes it
/// carries, the images' keys and the files as attached (their canonical path
/// tells two spellings of one file apart). Two equal drafts send one prompt,
/// so an answer that finds a different one in the composer answers a press
/// that is over.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Draft {
    /// The composer's text, trimmed: what `!` and `/` are read from.
    typed: String,
    /// Each waiting paste's text, in order: a card removed while the check
    /// ran (or one that lost its token) is a different draft.
    pasted: Vec<String>,
    /// The waiting images' keys, in strip order.
    images: Vec<u64>,
    /// The waiting files, in strip order.
    files: Vec<attachments::AttachedFile>,
}

/// What the disk check decides, from what the press would send, what the
/// composer holds as the answer lands and what the check found.
#[derive(Debug, PartialEq, Eq)]
enum AfterCheck {
    /// Send the press: the composer still holds it, no guard refuses it and
    /// the backend is running.
    Send,
    /// The composer still holds the press, but a guard refuses it: say why,
    /// and change nothing else.
    Warn(String),
    /// Do nothing at all: the press is over (the composer holds something
    /// else now), it would send nothing, or there is no backend to send to.
    Abort,
}

/// The words a refusal uses, already in the interface's language: the check
/// runs where no `cx` is at hand, so [`SessionView`] hands them in.
struct Wording {
    /// [`SHELL_ATTACHMENTS`].
    shell: String,
    /// [`IMAGES_REFUSED`]: what follows the model's name.
    images: String,
}

/// What to do once the disk answered, as a rule of its own: `asked` is the
/// draft the press would have sent, `now` what the composer holds as the
/// answer lands, `there` whether an attached path is still a file, `model`
/// the current model's name when it takes no image input, `ready` whether
/// the tab has a backend to send to, and `wording` the words its refusals
/// use. Every guard [`SessionView::submit`] ran before the check runs again
/// here, on the composer's state now, so `send` is never reached with
/// something a first Enter already refuses.
fn after_check(
    asked: &Draft,
    now: &Draft,
    there: impl Fn(&Path) -> bool,
    model: Option<&str>,
    ready: bool,
    wording: &Wording,
) -> AfterCheck {
    // The person changed the composer while the disk was asked: that press is
    // over. Nothing is sent, cleared or remembered, and no warning explains a
    // change they made themselves; another Enter starts the check again.
    if asked != now {
        return AfterCheck::Abort;
    }
    if now.typed.is_empty() && now.images.is_empty() && now.files.is_empty() {
        return AfterCheck::Abort;
    }
    // The guards `submit` ran before the check, on the composer as it is now.
    let shell = now.typed.starts_with('!');
    if shell && (!now.images.is_empty() || !now.files.is_empty()) {
        return AfterCheck::Warn(wording.shell.clone());
    }
    if !shell
        && !now.images.is_empty()
        && let Some(model) = model
    {
        return AfterCheck::Warn(image_warning(model, &wording.images));
    }
    // Then the disk's own answer, and a backend to send to.
    if let Some(message) = attachments::missing_files(&now.files, there) {
        return AfterCheck::Warn(message);
    }
    if !ready {
        return AfterCheck::Abort;
    }
    AfterCheck::Send
}

/// The id of the inline token marking a skill the prompt invokes, so the
/// composer draws it in the theme's accent instead of a paste's chip.
pub(super) const SKILL_TOKEN_ID: &str = "skill-reference";

/// The token a skill's reference is in the composer: its own `/skill:name`,
/// kept as one editing unit and labeled as itself.
fn skill_reference(command: &str) -> InlineToken {
    InlineToken::new(SKILL_TOKEN_ID, command)
}

/// The `/query` the caret ends, from its `/`; None when the caret left it.
fn slash_query_at(text: &str, cursor: usize) -> Option<Range<usize>> {
    let caret = cursor.min(text.len());
    let before = &text[..caret];
    let start = before.rfind('/')?;
    let query = &before[start..];
    let word = before[..start].chars().next_back();
    (!query.contains(char::is_whitespace) && word.is_none_or(char::is_whitespace))
        .then_some(start..caret)
}

/// The editor position (line, UTF-16 column) of byte `offset` in `text`.
fn position_at(text: &str, offset: usize) -> Position {
    let before = &text[..offset.min(text.len())];
    let line = before.matches('\n').count() as u32;
    let column = before
        .rsplit('\n')
        .next()
        .unwrap_or_default()
        .chars()
        .map(char::len_utf16)
        .sum::<usize>() as u32;
    Position::new(line, column)
}

#[cfg(test)]
mod tests {
    // Name what is needed: a glob would bring gpui's `test` attribute, which
    // would shadow `#[test]` (see `view_tests`).
    use std::path::{Path, PathBuf};

    use super::{AfterCheck, Draft, Wording, after_check, attachments, image_warning};

    /// What a refusal says in the tests: any text proves which guard refused,
    /// and that the caller's words are the ones shown.
    const SHELL: &str = "a shell command carries no attachments";
    const IMAGES: &str = "takes no images";

    /// The words every refusal here is given.
    fn wording() -> Wording {
        Wording {
            shell: SHELL.to_string(),
            images: IMAGES.to_string(),
        }
    }

    /// A file as the composer holds it; `path` is what the prompt names.
    fn file(path: &str) -> attachments::AttachedFile {
        attachments::AttachedFile {
            name: path.rsplit('/').next().unwrap_or(path).to_string(),
            path: PathBuf::from(path),
            canonical: PathBuf::from(path),
            bytes: 12,
            remote: None,
        }
    }

    /// A draft holding only `typed`.
    fn typed(text: &str) -> Draft {
        Draft {
            typed: text.to_string(),
            ..Draft::default()
        }
    }

    /// The decision for `asked` and `now`, with every file still on disk, a
    /// model that takes images and a running backend.
    fn decide(asked: &Draft, now: &Draft) -> AfterCheck {
        after_check(asked, now, |_: &Path| true, None, true, &wording())
    }

    /// The press and the composer agree, the file is there and nothing
    /// refuses it: it is sent.
    #[test]
    fn an_unchanged_press_with_its_files_there_is_sent() {
        let asked = Draft {
            typed: "look".into(),
            pasted: vec!["a long\npaste".into()],
            images: vec![7],
            files: vec![file("/work/a.pdf")],
        };
        assert_eq!(decide(&asked, &asked.clone()), AfterCheck::Send);
    }

    /// A file gone from disk while the check ran is named, one per line, and
    /// nothing is sent.
    #[test]
    fn a_gone_file_is_named_and_nothing_is_sent() {
        let asked = Draft {
            files: vec![file("/work/a.pdf"), file("/work/b.txt")],
            ..Draft::default()
        };
        let there = |path: &Path| !path.ends_with("b.txt");
        assert_eq!(
            after_check(&asked, &asked.clone(), there, None, true, &wording()),
            AfterCheck::Warn(
                "b.txt is no longer there; remove it from the attachments to send.".to_string()
            )
        );
    }

    /// The press is the one that was asked about: a composer that changed
    /// while the disk was checked sends nothing, says nothing and remembers
    /// nothing. Another Enter starts over.
    #[test]
    fn a_composer_changed_while_the_check_ran_sends_nothing() {
        let asked = Draft {
            typed: "look".into(),
            pasted: vec!["a long\npaste".into()],
            images: vec![7],
            files: vec![file("/work/a.pdf")],
        };
        let changed: [(&str, Draft); 5] = [
            (
                "the tile was removed",
                Draft {
                    files: Vec::new(),
                    ..asked.clone()
                },
            ),
            (
                "the text was typed over",
                Draft {
                    typed: "look at this".into(),
                    ..asked.clone()
                },
            ),
            (
                "the pasted card was removed",
                Draft {
                    pasted: Vec::new(),
                    ..asked.clone()
                },
            ),
            (
                "the image was removed",
                Draft {
                    images: Vec::new(),
                    ..asked.clone()
                },
            ),
            (
                "another file was attached",
                Draft {
                    files: vec![file("/work/a.pdf"), file("/work/b.txt")],
                    ..asked.clone()
                },
            ),
        ];
        for (what, now) in changed {
            assert_eq!(decide(&asked, &now), AfterCheck::Abort, "{what}");
        }
        // A `!` command typed with the file still attached changed the text,
        // so the press is over before the shell guard is reached (see
        // `a_shell_command_never_carries_attachments` for that guard).
        let shell = Draft {
            typed: "!ls".into(),
            ..asked.clone()
        };
        assert_eq!(decide(&asked, &shell), AfterCheck::Abort);
    }

    /// A `!` command never carries attachments: were the composer to hold one
    /// when the answer lands, it is refused instead of run.
    #[test]
    fn a_shell_command_never_carries_attachments() {
        let shell = Draft {
            typed: "!ls".into(),
            files: vec![file("/work/a.pdf")],
            ..Draft::default()
        };
        assert_eq!(
            decide(&shell, &shell.clone()),
            AfterCheck::Warn(SHELL.to_string())
        );
        // The same with an image, and a shell command with none is sent.
        let images = Draft {
            images: vec![7],
            ..shell.clone()
        };
        assert_eq!(
            decide(&images, &images.clone()),
            AfterCheck::Warn(SHELL.to_string())
        );
        let alone = typed("!ls");
        assert_eq!(decide(&alone, &alone.clone()), AfterCheck::Send);
    }

    /// A model switched to one without image input while the check ran is
    /// named when the answer lands, and nothing is sent.
    #[test]
    fn a_model_without_image_input_refuses_the_images() {
        let asked = Draft {
            typed: "look".into(),
            images: vec![7],
            ..Draft::default()
        };
        assert_eq!(
            after_check(
                &asked,
                &asked.clone(),
                |_: &Path| true,
                Some("gpt-4"),
                true,
                &wording()
            ),
            AfterCheck::Warn(image_warning("gpt-4", IMAGES))
        );
        assert_eq!(image_warning("gpt-4", IMAGES), format!("gpt-4 {}", IMAGES));
        // A model that takes images sends them.
        assert_eq!(decide(&asked, &asked.clone()), AfterCheck::Send);
    }

    /// Nothing to send, or nowhere to send it: the answer changes nothing. A
    /// draft is trimmed as the composer's text is ([`SessionView::draft`]),
    /// so blank text is an empty draft here.
    #[test]
    fn an_empty_press_or_a_missing_backend_sends_nothing() {
        let empty = Draft::default();
        assert_eq!(decide(&empty, &empty.clone()), AfterCheck::Abort);
        let asked = Draft {
            typed: "look".into(),
            files: vec![file("/work/a.pdf")],
            ..Draft::default()
        };
        assert_eq!(
            after_check(
                &asked,
                &asked.clone(),
                |_: &Path| true,
                None,
                false,
                &wording()
            ),
            AfterCheck::Abort
        );
    }
}
