//! Configuration › Devices › Dictation: which microphone dictation records
//! from, a test that shows its level, and the words it should write exactly.
//! Gentle Shell owns all of it (`voice_settings`, `voice_set_settings`,
//! `voice_test_start`, `voice_test_stop`, `voice_microphone`), so the page
//! asks the active agent tab's Shell and never opens a microphone itself. The
//! test runs only while the page shows it, and no audio is kept.
//!
//! A change shows at once and is saved behind; the answer, or a fresh read
//! after a failure, puts the page back on what is really saved.

use std::time::Duration;

use gpui_kit::assets::IconName;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::{Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use pi_rpc::desktop_rpc::{
    DesktopMethod, VoiceMicrophone, VoiceMicrophoneChoice, VoiceMicrophoneUpdate, VoiceSettings,
    VoiceSettingsChange,
};

use super::SettingsView;
use super::layout::{Tone, field, note, pending_row, section_described, setting, stacked};
use super::navigation::SettingsPage;
use crate::features::session::{ReadFailure, ReadOutcome, ReadRequest, ReadSupport, ReadTicket};
use crate::shared::button::ActionButton;
use crate::shared::{language, ui};

/// The longest word Gentle Shell keeps.
const WORD_CHARS: usize = 40;

/// The steps of the level Gentle Shell reports.
const LEVELS: u8 = 10;

/// An open microphone that stays silent this long may be muted.
const QUIET: Duration = Duration::from_secs(3);

/// What a ticket asked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Asked {
    Read,
    Save,
    Test,
    StopTest,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
enum Test {
    #[default]
    Off,
    Opening,
    Open {
        level: u8,
        /// Something was heard since it opened.
        heard: bool,
        /// Nothing was heard for [`QUIET`].
        quiet: bool,
    },
}

/// What the words' card says about the last thing done there.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Message {
    Added(String),
    Removed(String),
    Duplicate(String),
    TooLong,
    BadCharacter,
    Full,
    Failed(String),
}

/// Why the microphones or the test failed: Gentle Shell's code, or a
/// request's own failure.
#[derive(Debug, Clone, PartialEq, Eq)]
enum MicrophoneError {
    Code(String),
    Text(String),
}

/// The page's state, without a window or a session.
#[derive(Debug, Default)]
struct Dictation {
    settings: Option<VoiceSettings>,
    test: Test,
    error: Option<MicrophoneError>,
    message: Option<Message>,
    /// The last word removed and where it was, for Undo.
    removed: Option<(usize, String)>,
}

impl Dictation {
    /// The chosen microphone when it is not connected.
    fn missing(&self) -> Option<&VoiceMicrophoneChoice> {
        let settings = self.settings.as_ref()?;
        let chosen = settings.microphone.as_ref()?;
        let listed = settings
            .microphones
            .as_ref()
            .is_none_or(|list| list.iter().any(|microphone| microphone.id == chosen.id));
        let refused = matches!(&self.error, Some(MicrophoneError::Code(code)) if code == "microphone_missing");
        (!listed || refused).then_some(chosen)
    }

    fn choose(&mut self, choice: Option<VoiceMicrophoneChoice>) -> Option<VoiceSettingsChange> {
        let settings = self.settings.as_mut()?;
        self.error = None;
        if settings.microphone == choice {
            return None;
        }
        settings.microphone = choice.clone();
        Some(VoiceSettingsChange::Microphone(choice))
    }

    /// Add what was typed; `None` when there is nothing to save, with the
    /// reason in `message`.
    fn add(&mut self, typed: &str) -> Option<VoiceSettingsChange> {
        let settings = self.settings.as_mut()?;
        let word = typed.trim();
        if word.is_empty() {
            return None;
        }
        let known = |kept: &&String| kept.to_lowercase() == word.to_lowercase();
        let refused = if let Some(kept) = settings.vocabulary.iter().find(known) {
            Some(Message::Duplicate(kept.clone()))
        } else if word.chars().count() > WORD_CHARS {
            Some(Message::TooLong)
        } else if !writable(word) {
            Some(Message::BadCharacter)
        } else if settings.vocabulary.len() as u64 >= settings.vocabulary_limit {
            Some(Message::Full)
        } else {
            None
        };
        if refused.is_some() {
            self.message = refused;
            return None;
        }
        settings.vocabulary.push(word.to_owned());
        self.message = Some(Message::Added(word.to_owned()));
        self.removed = None;
        Some(VoiceSettingsChange::Vocabulary(settings.vocabulary.clone()))
    }

    fn remove(&mut self, word: &str) -> Option<VoiceSettingsChange> {
        let settings = self.settings.as_mut()?;
        let at = settings.vocabulary.iter().position(|kept| kept == word)?;
        let word = settings.vocabulary.remove(at);
        self.message = Some(Message::Removed(word.clone()));
        self.removed = Some((at, word));
        Some(VoiceSettingsChange::Vocabulary(settings.vocabulary.clone()))
    }

    fn undo(&mut self) -> Option<VoiceSettingsChange> {
        let settings = self.settings.as_mut()?;
        let (at, word) = self.removed.take()?;
        let at = at.min(settings.vocabulary.len());
        settings.vocabulary.insert(at, word);
        self.message = None;
        Some(VoiceSettingsChange::Vocabulary(settings.vocabulary.clone()))
    }

    /// What is saved, as Gentle Shell answered it.
    fn adopt(&mut self, mut saved: VoiceSettings) {
        if saved.microphones.is_none() {
            saved.microphones = self.settings.take().and_then(|old| old.microphones);
        }
        self.settings = Some(saved);
    }

    fn list(&mut self, microphones: Option<Vec<VoiceMicrophone>>) {
        if let (Some(settings), Some(list)) = (self.settings.as_mut(), microphones) {
            settings.microphones = Some(list);
        }
    }

    /// The microphones or the test moved. True when the microphone has just
    /// opened.
    fn follow(&mut self, update: VoiceMicrophoneUpdate) -> bool {
        self.list(update.microphones);
        let failed = update.error.is_some();
        if let Some(code) = update.error {
            self.error = Some(MicrophoneError::Code(code));
        }
        let before = self.test;
        self.test = match (update.testing, before) {
            // The list can answer while the test is still opening.
            (false, Test::Opening) if !failed => Test::Opening,
            // Stopped here while its last levels were on their way.
            (false, _) | (true, Test::Off) => Test::Off,
            (true, Test::Opening) => Test::Open {
                level: update.level,
                heard: update.level > 0,
                quiet: false,
            },
            (true, Test::Open { heard, quiet, .. }) => {
                let heard = heard || update.level > 0;
                Test::Open {
                    level: update.level,
                    heard,
                    quiet: quiet && !heard,
                }
            }
        };
        before == Test::Opening && matches!(self.test, Test::Open { .. })
    }

    fn still_quiet(&mut self) {
        if let Test::Open {
            heard: false,
            quiet,
            ..
        } = &mut self.test
        {
            *quiet = true;
        }
    }
}

/// Whether Gentle Shell can keep `word`: letters, digits and a few signs, the
/// first one a letter or a digit.
fn writable(word: &str) -> bool {
    word.starts_with(char::is_alphanumeric)
        && word.chars().all(|c| {
            c.is_alphanumeric() || " .'+#_-".contains(c) || ('\u{300}'..='\u{36f}').contains(&c)
        })
}

pub(super) struct DictationUi {
    state: Dictation,
    word: Entity<InputState>,
    pending: Vec<(ReadTicket, Asked)>,
    /// Asked while the tab's probe had not answered.
    awaiting: bool,
    _quiet: Task<()>,
    _subscriptions: [Subscription; 2],
}

impl DictationUi {
    pub(super) fn new(window: &mut Window, cx: &mut Context<SettingsView>) -> Self {
        let word = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(language::text(cx, "settings.dictation.words.placeholder"))
        });
        let typed = cx.subscribe_in(
            &word,
            window,
            |this, input, event: &InputEvent, window, cx| match event {
                InputEvent::PressEnter { .. } => this.add_word(window, cx),
                InputEvent::Change if !input.read(cx).value().is_empty() => {
                    // What was wrong with the last word is being fixed.
                    this.dictation.state.message = None;
                    cx.notify();
                }
                _ => {}
            },
        );
        Self {
            state: Dictation::default(),
            word,
            pending: Vec::new(),
            awaiting: false,
            _quiet: Task::ready(()),
            _subscriptions: [
                typed,
                // Closing Configuration never leaves the microphone open.
                cx.on_release(|this, cx| this.stop_microphone_test(cx)),
            ],
        }
    }

    /// Whether the page asked Gentle Shell for anything: it has the settings,
    /// why they could not be read, or an answer on its way.
    fn has_asked(&self) -> bool {
        self.state.settings.is_some() || self.state.error.is_some() || !self.pending.is_empty()
    }

    /// Whether an answer to `what` is still on its way.
    fn asked(&self, what: Asked) -> bool {
        self.pending.iter().any(|(_, asked)| *asked == what)
    }

    /// Gentle Shell was replaced: its test went with it. Its settings go too,
    /// so nothing is added to an old list before the new one's are read.
    fn replaced(&mut self) {
        self.state.test = Test::Off;
        self.state.settings = None;
        self.awaiting = true;
    }

    pub(super) fn refresh_placeholder(&self, window: &mut Window, cx: &mut App) {
        let text = language::text(cx, "settings.dictation.words.placeholder");
        self.word
            .update(cx, |state, cx| state.set_placeholder(text, window, cx));
    }
}

impl SettingsView {
    /// Read the settings when the page opens; Gentle Shell then looks for
    /// microphones, so one plugged in since is listed.
    pub(super) fn ask_dictation(&mut self, cx: &mut Context<Self>) {
        let Some(session) = self.session.clone() else {
            return;
        };
        let support = session.read(cx).read_support(DesktopMethod::VoiceSettings);
        self.dictation.awaiting = support == ReadSupport::NotReady;
        if support == ReadSupport::Rpc {
            self.dictation.state.error = None;
            self.send_dictation(ReadRequest::VoiceSettings, Asked::Read, cx);
        }
    }

    fn send_dictation(&mut self, request: ReadRequest, asked: Asked, cx: &mut App) {
        let Some(session) = self.session.clone() else {
            return;
        };
        match session.update(cx, |session, cx| session.read(request, cx)) {
            Ok(ticket) => self.dictation.pending.push((ticket, asked)),
            Err(failure) => self.dictation_failed(asked, &failure, cx),
        }
    }

    fn save_dictation(&mut self, change: Option<VoiceSettingsChange>, cx: &mut Context<Self>) {
        if let Some(change) = change {
            self.send_dictation(ReadRequest::SetVoiceSettings(change), Asked::Save, cx);
        }
        cx.notify();
    }

    fn dictation_failed(&mut self, asked: Asked, failure: &ReadFailure, cx: &mut App) {
        let text = failure.message(&ReadFailure::words(cx));
        let state = &mut self.dictation.state;
        match asked {
            Asked::Read => state.error = Some(MicrophoneError::Text(text)),
            Asked::Save => state.message = Some(Message::Failed(text)),
            Asked::Test => {
                state.test = Test::Off;
                state.error = Some(MicrophoneError::Text(text));
            }
            // Another test may have started since: it goes on.
            Asked::StopTest => state.error = Some(MicrophoneError::Text(text)),
        }
    }

    /// The tab changed: its probe answered, or an answer or a microphone
    /// event arrived.
    pub(super) fn dictation_changed(&mut self, cx: &mut Context<Self>) {
        let Some(session) = self.session.clone() else {
            return;
        };
        let support = session.read(cx).read_support(DesktopMethod::VoiceSettings);
        if support != ReadSupport::NotReady {
            if self.dictation.awaiting {
                self.ask_dictation(cx);
                cx.notify();
            }
        } else if self.dictation.has_asked() && !self.dictation.awaiting {
            self.dictation.replaced();
            cx.notify();
        }
        // Every answer is taken before any is adopted: what is left in
        // `pending` is what is still on its way.
        let mut answers = Vec::new();
        for (ticket, asked) in std::mem::take(&mut self.dictation.pending) {
            match session.update(cx, |session, _| session.take_read(ticket)) {
                Some(outcome) => answers.push((asked, outcome)),
                None => self.dictation.pending.push((ticket, asked)),
            }
        }
        // Gentle Shell takes one request at a time: until it answers a start,
        // what it says of a test is about an earlier one.
        let starting = self.dictation.asked(Asked::Test);
        let mut reread = false;
        for (asked, outcome) in answers {
            cx.notify();
            match outcome {
                ReadOutcome::VoiceSettings(saved) => {
                    // An older answer must not undo a change still on its way,
                    // nor one from before a restart pass for the new settings.
                    if support != ReadSupport::NotReady && !self.dictation.asked(Asked::Save) {
                        self.dictation.state.adopt(saved);
                    }
                }
                ReadOutcome::Failed(ReadFailure::Dropped) => {
                    self.dictation.replaced();
                    if asked == Asked::Save {
                        self.dictation_failed(asked, &ReadFailure::Dropped, cx);
                    }
                }
                ReadOutcome::Failed(_) if asked == Asked::Test && starting => {}
                ReadOutcome::Failed(failure) => {
                    self.dictation_failed(asked, &failure, cx);
                    reread |= asked == Asked::Save;
                }
                _ => {}
            }
        }
        if reread && !self.dictation.awaiting {
            // The page showed the change already: go back to what is saved.
            self.send_dictation(ReadRequest::VoiceSettings, Asked::Read, cx);
        }
        if let Some(update) = session.update(cx, |session, _| session.take_voice_microphone_event())
        {
            if starting {
                self.dictation.state.list(update.microphones);
            } else if self.dictation.state.follow(update) {
                self.dictation._quiet = cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(QUIET).await;
                    let _ = this.update(cx, |this, cx| {
                        this.dictation.state.still_quiet();
                        cx.notify();
                    });
                });
            }
            cx.notify();
        }
    }

    fn choose_microphone(&mut self, choice: Option<VoiceMicrophoneChoice>, cx: &mut Context<Self>) {
        self.stop_microphone_test(cx);
        let change = self.dictation.state.choose(choice);
        self.save_dictation(change, cx);
    }

    fn start_microphone_test(&mut self, cx: &mut Context<Self>) {
        self.dictation.state.error = None;
        self.dictation.state.test = Test::Opening;
        self.send_dictation(ReadRequest::VoiceTest { start: true }, Asked::Test, cx);
        cx.notify();
    }

    /// Close the test's microphone, if it has one open or opening.
    pub(super) fn stop_microphone_test(&mut self, cx: &mut App) {
        if self.dictation.state.test != Test::Off {
            self.dictation.state.test = Test::Off;
            self.send_dictation(ReadRequest::VoiceTest { start: false }, Asked::StopTest, cx);
        }
    }

    fn add_word(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let input = self.dictation.word.clone();
        let typed = input.read(cx).value();
        let change = self.dictation.state.add(&typed);
        if change.is_some() {
            input.update(cx, |state, cx| state.set_value("", window, cx));
        }
        self.save_dictation(change, cx);
    }

    /// Devices › Dictation.
    pub(super) fn dictation_page(&self, cx: &mut Context<Self>) -> Div {
        let support = self.session.as_ref().map(|session| {
            let session = session.read(cx);
            (
                session.read_support(DesktopMethod::VoiceSettings),
                session.agent().is_some(),
            )
        });
        let text = |key: &'static str| language::text(cx, key);
        let unavailable = unavailable_note(support);
        let page = v_flex().gap_3();
        let microphone = section_described(
            IconName::Mic,
            text("settings.dictation.microphone.section"),
            text("settings.dictation.microphone.description"),
        );
        if let Some(key) = unavailable {
            return page.child(microphone.child(note(Tone::Info, text(key))));
        }
        let Some(settings) = &self.dictation.state.settings else {
            return page.child(match &self.dictation.state.error {
                Some(error) => microphone.child(note(Tone::Danger, error_text(error, cx))),
                None => microphone.child(pending_row(
                    text("settings.dictation.microphone.input"),
                    text("settings.dictation.checking"),
                )),
            });
        };
        page.child(self.microphone_rows(microphone, settings, cx))
            .child(self.words_section(settings, cx))
    }

    fn microphone_rows(&self, card: Div, settings: &VoiceSettings, cx: &mut Context<Self>) -> Div {
        let text = |key: &'static str| language::text(cx, key);
        let state = &self.dictation.state;
        let missing = state.missing();
        let (level, quiet) = match state.test {
            Test::Open { level, quiet, .. } => (level, quiet),
            _ => (0, false),
        };
        let button = ActionButton::new("microphone-test").secondary().small();
        let button = match state.test {
            Test::Off => button
                .icon(Icon::new(IconName::Play))
                .label(text("settings.dictation.test.start"))
                .disabled(!settings.installed || missing.is_some())
                .on_click(cx.listener(|this, _, _, cx| this.start_microphone_test(cx))),
            Test::Opening | Test::Open { .. } => button
                .icon(Icon::new(IconName::Square))
                .loading(state.test == Test::Opening)
                .label(text("settings.dictation.test.stop"))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.stop_microphone_test(cx);
                    cx.notify();
                })),
        };
        let card = card
            .child(setting(
                text("settings.dictation.microphone.input"),
                Some(text("settings.dictation.microphone.hint").into()),
                self.microphone_picker(settings, cx),
            ))
            .when_some(missing, |card, chosen| {
                card.child(note(
                    Tone::Warning,
                    text("settings.dictation.microphone.missing").replace("{name}", &chosen.name),
                ))
                .child(
                    h_flex().pt_2().pb_3().justify_end().child(
                        ActionButton::new("microphone-use-default")
                            .secondary()
                            .small()
                            .label(text("settings.dictation.microphone.use_default"))
                            .on_click(
                                cx.listener(|this, _, _, cx| this.choose_microphone(None, cx)),
                            ),
                    ),
                )
            })
            .child(setting(
                text("settings.dictation.test.title"),
                Some(text("settings.dictation.test.hint").into()),
                h_flex().gap_3().child(meter(level)).child(button),
            ));
        let told = if !settings.installed {
            Some((Tone::Info, text("settings.dictation.not_installed")))
        } else if quiet {
            Some((Tone::Warning, text("settings.dictation.test.quiet")))
        } else {
            state
                .error
                .as_ref()
                .filter(|_| missing.is_none())
                .map(|error| (Tone::Danger, error_text(error, cx)))
        };
        card.when_some(told, |card, (tone, text)| card.child(note(tone, text)))
    }

    fn microphone_picker(&self, settings: &VoiceSettings, cx: &Context<Self>) -> AnyElement {
        let chosen = settings.microphone.clone();
        let list = settings.microphones.clone().unwrap_or_default();
        let label = match &chosen {
            Some(chosen) => chosen.name.clone(),
            None => language::text(cx, "settings.dictation.microphone.default"),
        };
        let view = cx.weak_entity();
        ActionButton::new("microphone-picker")
            .secondary()
            .small()
            .dropdown_caret(true)
            .max_w(rems(300. / 16.))
            .min_w_0()
            .label(label)
            .dropdown_menu(move |menu, _, cx| {
                let choose = |choice: Option<VoiceMicrophoneChoice>| {
                    let view = view.clone();
                    move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
                        let choice = choice.clone();
                        let _ = view.update(cx, |this, cx| this.choose_microphone(choice, cx));
                    }
                };
                let now = list
                    .iter()
                    .find(|microphone| microphone.is_default)
                    .map(|microphone| {
                        language::text(cx, "settings.dictation.microphone.now")
                            .replace("{name}", &microphone.name)
                    });
                let default = language::text(cx, "settings.dictation.microphone.default");
                let menu = menu.item(
                    PopupMenuItem::element(move |_, _| {
                        v_flex().py_1().child(default.clone()).children(
                            now.clone()
                                .map(|now| div().text_xs().text_color(ui::muted()).child(now)),
                        )
                    })
                    .checked(chosen.is_none())
                    .on_click(choose(None)),
                );
                list.iter().fold(menu, |menu, microphone| {
                    let VoiceMicrophone { id, name, .. } = microphone.clone();
                    let checked = chosen.as_ref().is_some_and(|chosen| chosen.id == id);
                    menu.item(
                        PopupMenuItem::new(name.clone())
                            .checked(checked)
                            .on_click(choose(Some(VoiceMicrophoneChoice { id, name }))),
                    )
                })
            })
            .into_any_element()
    }

    fn words_section(&self, settings: &VoiceSettings, cx: &mut Context<Self>) -> Div {
        let text = |key: &'static str| language::text(cx, key);
        let state = &self.dictation.state;
        let count = text("settings.dictation.words.count")
            .replace("{count}", &settings.vocabulary.len().to_string())
            .replace("{limit}", &settings.vocabulary_limit.to_string());
        let told = state.message.as_ref().map(|message| told(message, &text));
        let refused = matches!(told, Some((Tone::Warning, _)));
        let undo = state.removed.is_some() && matches!(state.message, Some(Message::Removed(_)));
        let entry = v_flex()
            .gap_2()
            .child(
                h_flex()
                    .gap_2()
                    .child(div().flex_1().min_w_0().child(field(
                        Input::new(&self.dictation.word).appearance(false).small(),
                        refused,
                    )))
                    .child(
                        ActionButton::new("dictation-add-word")
                            .secondary()
                            .icon(Icon::new(IconName::Plus))
                            .label(text("settings.dictation.words.add"))
                            .on_click(cx.listener(|this, _, window, cx| this.add_word(window, cx))),
                    ),
            )
            .when_some(told, |entry, (tone, text_)| {
                entry.child(note(tone, text_).when(undo, |note| {
                    note.items_center().child(
                        ActionButton::new("dictation-undo-remove")
                            .ghost()
                            .small()
                            .label(text("settings.dictation.words.undo"))
                            .on_click(cx.listener(|this, _, _, cx| {
                                let change = this.dictation.state.undo();
                                this.save_dictation(change, cx);
                            })),
                    )
                }))
            });
        let words = settings.vocabulary.iter().map(|word| {
            let removed = word.clone();
            h_flex()
                .max_w_full()
                .pl_3()
                .pr_1()
                .py_0p5()
                .gap_1()
                .rounded_full()
                .bg(ui::well())
                .border_1()
                .border_color(ui::border())
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_sm()
                        .text_color(ui::fg())
                        .child(word.clone()),
                )
                .child(
                    ActionButton::new(SharedString::from(format!("dictation-remove:{word}")))
                        .ghost()
                        .small()
                        .rounded_full()
                        .icon(Icon::new(IconName::X))
                        .tooltip(text("settings.dictation.words.remove").replace("{word}", word))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let change = this.dictation.state.remove(&removed);
                            this.save_dictation(change, cx);
                        })),
                )
        });
        section_described(
            IconName::BookOpen,
            text("settings.dictation.words.section"),
            text("settings.dictation.words.description"),
        )
        .child(stacked(
            text("settings.dictation.words.title"),
            Some(count.into()),
            entry,
        ))
        .child(if settings.vocabulary.is_empty() {
            div()
                .text_xs()
                .text_color(ui::muted())
                .child(text("settings.dictation.words.empty"))
        } else {
            h_flex().flex_wrap().gap_2().children(words)
        })
    }

    /// Another page shows: the test ends with the page that showed it.
    pub(super) fn dictation_page_shown(&mut self, page: SettingsPage, cx: &mut Context<Self>) {
        if page == SettingsPage::DevicesDictation {
            self.ask_dictation(cx);
        } else {
            self.stop_microphone_test(cx);
        }
    }
}

/// The voice level, as bars that light up from the left.
fn meter(level: u8) -> Div {
    h_flex().gap_0p5().children((0..LEVELS).map(|step| {
        div()
            .w(rems(6. / 16.))
            .h(rems(18. / 16.))
            .rounded_xs()
            .bg(if step < level {
                ui::accent()
            } else {
                ui::border()
            })
    }))
}

fn told(message: &Message, text: &dyn Fn(&'static str) -> String) -> (Tone, String) {
    let about = |key, word: &str| text(key).replace("{word}", word);
    match message {
        Message::Added(word) => (Tone::Success, about("settings.dictation.words.added", word)),
        Message::Removed(word) => (Tone::Info, about("settings.dictation.words.removed", word)),
        Message::Duplicate(word) => (
            Tone::Warning,
            about("settings.dictation.words.duplicate", word),
        ),
        Message::TooLong => (Tone::Warning, text("settings.dictation.words.too_long")),
        Message::BadCharacter => (
            Tone::Warning,
            text("settings.dictation.words.bad_character"),
        ),
        Message::Full => (Tone::Warning, text("settings.dictation.words.full")),
        Message::Failed(why) => (Tone::Danger, why.clone()),
    }
}

fn error_text(error: &MicrophoneError, cx: &App) -> String {
    match error {
        MicrophoneError::Text(text) => text.clone(),
        MicrophoneError::Code(code) => language::text(
            cx,
            match code.as_str() {
                "microphones_failed" => "settings.dictation.microphone.list_failed",
                "no_microphone" => "settings.dictation.microphone.none",
                _ => "session.voice.error.capture_failed",
            },
        ),
    }
}

/// The catalog key of the note under Microphone when the page can't read
/// dictation settings: no tab at all, an old Gentle Shell, or a native Claude
/// or Antigravity tab (one that doesn't advertise `voice_settings`; an open
/// Gentle Shell tab provides them).
fn unavailable_note(support: Option<(ReadSupport, bool)>) -> Option<&'static str> {
    match support {
        None => Some("settings.dictation.open_a_tab"),
        Some((ReadSupport::Legacy, true)) => Some("settings.dictation.open_a_shell_tab"),
        Some((ReadSupport::Legacy, false)) => Some("settings.dictation.update_needed"),
        _ => None,
    }
}

#[cfg(test)]
#[path = "tests/dictation_saves.rs"]
mod saves_tests;

#[cfg(test)]
mod tests {
    use pi_rpc::desktop_rpc::{
        VoiceMicrophone, VoiceMicrophoneChoice, VoiceMicrophoneUpdate, VoiceSettings,
        VoiceSettingsChange,
    };

    use super::{Dictation, Message, Test, unavailable_note, writable};
    use crate::features::session::ReadSupport;

    fn microphone(id: &str) -> VoiceMicrophone {
        VoiceMicrophone {
            id: id.into(),
            name: id.to_uppercase(),
            is_default: id == "headset",
        }
    }

    fn choice(id: &str) -> VoiceMicrophoneChoice {
        VoiceMicrophoneChoice {
            id: id.into(),
            name: id.to_uppercase(),
        }
    }

    fn page(words: &[&str]) -> Dictation {
        Dictation {
            settings: Some(VoiceSettings {
                installed: true,
                microphone: None,
                microphones: Some(vec![microphone("headset"), microphone("webcam")]),
                vocabulary: words.iter().map(|word| word.to_string()).collect(),
                vocabulary_limit: 3,
            }),
            ..Dictation::default()
        }
    }

    fn update(testing: bool, level: u8, error: Option<&str>) -> VoiceMicrophoneUpdate {
        VoiceMicrophoneUpdate {
            microphones: None,
            testing,
            level,
            error: error.map(str::to_owned),
        }
    }

    fn words(change: Option<VoiceSettingsChange>) -> Vec<String> {
        match change {
            Some(VoiceSettingsChange::Vocabulary(words)) => words,
            other => panic!("the whole list, got {other:?}"),
        }
    }

    #[test]
    fn a_word_is_added_once_trimmed_and_at_the_end() {
        let mut page = page(&["engram"]);
        assert_eq!(words(page.add("  Vetácora ")), ["engram", "Vetácora"]);
        assert_eq!(page.message, Some(Message::Added("Vetácora".into())));
        assert_eq!(page.add("ENGRAM"), None);
        assert_eq!(page.message, Some(Message::Duplicate("engram".into())));
        assert_eq!(page.add("   "), None);
    }

    #[test]
    fn a_word_gentle_shell_would_refuse_is_told_and_not_sent() {
        let mut page = page(&["a", "b"]);
        for (typed, why) in [
            ("x".repeat(41), Message::TooLong),
            ("and/or".into(), Message::BadCharacter),
            ("-flag".into(), Message::BadCharacter),
        ] {
            assert_eq!(page.add(&typed), None);
            assert_eq!(page.message, Some(why));
        }
        assert!(page.add(&"x".repeat(40)).is_some());
        assert_eq!(page.add("one more"), None);
        assert_eq!(page.message, Some(Message::Full));
        for word in ["C++", "C#", "node.js", "O'Neil", "snake_case", "e\u{301}"] {
            assert!(writable(word), "{word}");
        }
    }

    #[test]
    fn undo_puts_a_removed_word_back_in_its_place() {
        let mut page = page(&["a", "b", "c"]);
        assert_eq!(words(page.remove("b")), ["a", "c"]);
        assert_eq!(words(page.undo()), ["a", "b", "c"]);
        assert_eq!(page.undo(), None);
        page.remove("c");
        page.add("d");
        assert_eq!(page.undo(), None, "a later change ends the undo");
    }

    #[test]
    fn a_chosen_microphone_that_is_unplugged_is_told_until_another_is_chosen() {
        let mut page = page(&[]);
        assert_eq!(
            page.choose(Some(choice("webcam"))),
            Some(VoiceSettingsChange::Microphone(Some(choice("webcam"))))
        );
        assert_eq!(page.choose(Some(choice("webcam"))), None, "already chosen");
        assert_eq!(page.missing(), None);
        let mut unplugged = update(false, 0, None);
        unplugged.microphones = Some(vec![microphone("headset")]);
        page.follow(unplugged);
        assert_eq!(page.missing(), Some(&choice("webcam")));
        assert_eq!(
            page.choose(None),
            Some(VoiceSettingsChange::Microphone(None))
        );
        assert_eq!(page.missing(), None);
    }

    #[test]
    fn a_test_that_finds_the_microphone_gone_says_so_even_with_an_old_list() {
        let mut page = page(&[]);
        page.choose(Some(choice("webcam")));
        page.test = Test::Opening;
        page.follow(update(false, 0, Some("microphone_missing")));
        assert_eq!(
            (page.test, page.missing()),
            (Test::Off, Some(&choice("webcam")))
        );
    }

    #[test]
    fn the_test_shows_the_level_only_while_it_runs() {
        let mut page = page(&[]);
        page.test = Test::Opening;
        assert!(!page.follow(update(false, 0, None)), "a listing");
        assert_eq!(page.test, Test::Opening);
        assert!(page.follow(update(true, 0, None)));
        page.still_quiet();
        assert!(matches!(page.test, Test::Open { quiet: true, .. }));
        assert!(!page.follow(update(true, 6, None)));
        assert_eq!(
            page.test,
            Test::Open {
                level: 6,
                heard: true,
                quiet: false
            }
        );
        page.follow(update(false, 0, None));
        assert_eq!(page.test, Test::Off);
        page.follow(update(true, 4, None));
        assert_eq!(page.test, Test::Off, "a late level after stopping");
    }

    #[test]
    fn saved_settings_keep_the_microphones_already_listed() {
        let mut page = page(&["a"]);
        let mut saved = page.settings.clone().unwrap();
        saved.microphones = None;
        saved.vocabulary = vec!["b".into()];
        page.adopt(saved);
        let settings = page.settings.unwrap();
        assert_eq!(settings.microphones.unwrap().len(), 2);
        assert_eq!(settings.vocabulary, ["b"]);
    }

    #[test]
    fn dictation_note_for_native_tab_asks_for_a_gentle_shell_tab() {
        assert_eq!(
            unavailable_note(Some((ReadSupport::Legacy, true))),
            Some("settings.dictation.open_a_shell_tab")
        );
        assert_eq!(
            unavailable_note(Some((ReadSupport::Legacy, false))),
            Some("settings.dictation.update_needed")
        );
        assert_eq!(
            unavailable_note(None),
            Some("settings.dictation.open_a_tab")
        );
        assert_eq!(unavailable_note(Some((ReadSupport::Rpc, true))), None);
        assert_eq!(unavailable_note(Some((ReadSupport::NotReady, true))), None);
    }
}
