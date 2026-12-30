//! Music: gentle-stream (the generative player behind Gentle Shell's
//! `/gentle:music`) in the title bar. A ♪ button appears once the player is
//! installed (Configuration → Music); it opens a small player with the piece
//! you hear, play/pause, next, volume and a mood field ("rainy night in a
//! small café") that recomposes the music at the next bar.
//!
//! Following and controlling a running player goes over its Unix socket
//! ([`socket`]), without starting a process. `start` and `mood` are one
//! `gentle-stream ctl <action> --json` process each ([`client`]): they are
//! gentle-stream's own job (`start` may open audio, `mood` may invoke Gentle
//! Shell's model), so the app never re-implements startup or the model prompt.
//! A player in a backend (WSL) has no socket here: everything goes through the
//! CLI.
//!
//! An engine that keeps pieces also offers its library, exports and grooves
//! ([`library`]); with an older one none of that shows.
//!
//! Cheap when idle: the state is polled every few seconds (to follow a player
//! started elsewhere); the popover polls a little faster while it is open.

pub mod client;
mod library;
mod library_view;
#[cfg(unix)]
mod socket;
#[cfg(all(test, unix))]
mod tests;
mod view;

pub use view::title_button;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use gentle_core::backend::Backend;
use gentle_core::music::MusicState;
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::slider::{SliderEvent, SliderState};
use gpui_kit::*;

use crate::features::setup::music::{self as setup, MusicStatus};
use crate::shared::language;

/// How often a window in the background checks whether it came back.
const INACTIVE_POLL: Duration = Duration::from_secs(2);
/// A status or control request answers in well under this.
const CONTROL_TIMEOUT: Duration = Duration::from_secs(8);
/// Starting the player, or the model reading a mood, may take a while.
const SLOW_TIMEOUT: Duration = Duration::from_secs(120);
/// After the user moves the volume, the player's reported value is ignored
/// this long so an older poll can't snap the slider back.
const VOLUME_SETTLE: Duration = Duration::from_millis(1500);

/// What to send over the player's socket for `action`; `None` when it takes
/// the CLI: `start`, `mood`, and anything for a player in a backend.
#[cfg(unix)]
fn socket_request(backend: &Backend, action: &str, value: Option<&str>) -> Option<Vec<u8>> {
    if *backend != Backend::Local {
        return None;
    }
    gentle_core::music::wire::request(action, value)
}

/// One ctl request to run off the main thread.
struct Request {
    action: &'static str,
    value: Option<String>,
    shell: Option<PathBuf>,
    timeout: Duration,
}

impl Request {
    fn slow(action: &'static str) -> Self {
        Self {
            action,
            value: None,
            shell: None,
            timeout: SLOW_TIMEOUT,
        }
    }
}

/// Run one request against the resolved player, over its socket or the CLI.
/// `Ok(None)` means nothing is playing (or the player is gone), which callers
/// take as cleanly stopped.
fn run_request(
    action: &str,
    value: Option<&str>,
    shell: Option<&Path>,
    timeout: Duration,
) -> Result<Option<MusicState>, String> {
    let Some(player) = setup::player() else {
        return Ok(None);
    };
    #[cfg(unix)]
    let direct = socket_request(&crate::features::backend::saved(), action, value);
    #[cfg(unix)]
    if let Some(request) = direct {
        return answered(socket::send(&request));
    }
    answered(client::run(&player, action, value, shell, timeout))
}

fn answered(
    result: Result<Option<MusicState>, client::Error>,
) -> Result<Option<MusicState>, String> {
    match result {
        Ok(state) => Ok(state),
        Err(client::Error::NoPlayer) => Ok(None),
        Err(client::Error::Failed(error) | client::Error::Unknown(error)) => Err(error),
    }
}

/// What the player is busy with.
#[derive(Clone, Debug, PartialEq)]
pub enum Job {
    Starting,
    Composing(String),
    /// A saved piece or a playlist, by its name.
    Playing(String),
}

/// The title-bar button's look changed (installed, playing, paused).
pub struct MusicChanged;

pub struct Music {
    status: Option<MusicStatus>,
    /// `None`: nothing is playing.
    state: Option<MusicState>,
    job: Option<Job>,
    /// The last mood's result or the last error: text and whether it went well.
    note: Option<(String, bool)>,
    /// The player is open: poll faster.
    watching: bool,
    mood: Entity<InputState>,
    volume: Entity<SliderState>,
    /// The user is dragging the volume: the player's value doesn't move it.
    sliding: bool,
    /// A `volume` request is running: drags only update `volume_pending`.
    volume_in_flight: bool,
    /// The latest volume the user chose that no request carries yet.
    volume_pending: Option<u32>,
    /// When the user last moved the volume: answers to polls started before
    /// it carry the old value, so the slider ignores the player for a moment.
    volume_touched: Option<Instant>,
    /// This app started the player, so quitting the app stops it.
    started_here: bool,
    shelf: library::Shelf,
    _poll: Task<()>,
    _job: Task<()>,
    _status: Task<()>,
    _subscriptions: [Subscription; 3],
}

impl EventEmitter<MusicChanged> for Music {}

impl Music {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mood = cx.new(|cx| {
            InputState::new(window, cx).placeholder(language::text(cx, "music.mood.placeholder"))
        });
        let volume = cx.new(|_| {
            SliderState::new()
                .min(0.)
                .max(100.)
                .step(1.)
                .default_value(80.)
        });
        let subscriptions = [
            cx.subscribe_in(&mood, window, |this, _, event: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { .. } = event {
                    this.submit_mood(window, cx);
                }
            }),
            cx.subscribe(&volume, |this, _, event: &SliderEvent, cx| {
                let (value, done) = match event {
                    SliderEvent::Change(value) => (value.start(), false),
                    SliderEvent::Release(value) => (value.start(), true),
                };
                this.sliding = !done;
                let percent = value.round().clamp(0., 100.) as u32;
                this.set_volume(percent, cx);
            }),
            // A language chosen later: the mood field keeps the prompt it was
            // made with until it is given the new one (this view is made once
            // with the workspace).
            cx.observe_global_in::<language::InterfaceLanguage>(window, |this, window, cx| {
                this.refresh_placeholder(window, cx)
            }),
        ];
        let mut this = Self {
            status: None,
            state: None,
            job: None,
            note: None,
            watching: false,
            mood,
            volume,
            sliding: false,
            volume_in_flight: false,
            volume_pending: None,
            volume_touched: None,
            started_here: false,
            shelf: library::Shelf::new(cx),
            _poll: Task::ready(()),
            _job: Task::ready(()),
            _status: Task::ready(()),
            _subscriptions: subscriptions,
        };
        this._poll = cx.spawn_in(window, async move |this, cx| {
            loop {
                // Nobody looks at a window in the background: check back
                // without asking the player.
                let Ok((wait, poll)) = this.update_in(cx, |this, window, _| {
                    if window.is_window_active() {
                        this.next_poll()
                    } else {
                        (INACTIVE_POLL, None)
                    }
                }) else {
                    return;
                };
                cx.background_executor().timer(wait).await;
                crate::shared::diagnostics::tick();
                let Some(action) = poll else { continue };
                let result = cx
                    .background_executor()
                    .spawn(async move { run_request(action, None, None, CONTROL_TIMEOUT) })
                    .await;
                if this
                    .update_in(cx, |this, window, cx| this.apply(result, window, cx))
                    .is_err()
                {
                    return;
                }
            }
        });
        this.refresh(cx);
        this
    }

    /// A language chosen later: the mood field keeps the prompt it was made
    /// with until it is given the new one.
    fn refresh_placeholder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let placeholder = language::text(cx, "music.mood.placeholder");
        self.mood.update(cx, |state, cx| {
            state.set_placeholder(placeholder, window, cx)
        });
        cx.notify();
    }

    /// Look for the player again (after Configuration installs or removes it).
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        self.shelf.forget_engine();
        self._status = cx.spawn(async move |this, cx| {
            let status = cx
                .background_executor()
                .spawn(async { setup::status() })
                .await;
            let _ = this.update(cx, |this, cx| {
                if !status.usable() {
                    this.state = None;
                }
                this.status = Some(status);
                cx.emit(MusicChanged);
                cx.notify();
            });
        });
    }

    /// The button shows: gentle-stream is installed and runs here.
    pub fn available(&self) -> bool {
        self.status.as_ref().is_some_and(MusicStatus::usable)
    }

    pub fn playing(&self) -> bool {
        self.state.as_ref().is_some_and(|s| s.playing)
    }

    pub fn is_open(&self) -> bool {
        self.watching
    }

    /// The same controlled popover is opened by its trigger or a slash command.
    pub fn set_open(&mut self, open: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.watching == open {
            return;
        }
        self.watching = open;
        crate::features::browser::popover_open("music", open, window, cx);
        if open {
            self.opened(cx);
        }
        cx.emit(MusicChanged);
        cx.notify();
    }

    /// Use the existing ctl client and mood workflow, never a chat prompt.
    pub fn run_command(&mut self, args: &str, cx: &mut Context<Self>) {
        match args.trim() {
            "" | "status" => self.send_status(cx),
            "next" => self.next(cx),
            "stop" => self.stop(cx),
            "play" => self.send("play", None, None, CONTROL_TIMEOUT, cx),
            "pause" => self.send("pause", None, None, CONTROL_TIMEOUT, cx),
            mood => self.set_mood(mood.to_string(), cx),
        }
    }

    fn next_poll(&self) -> (Duration, Option<&'static str>) {
        if !self.available() {
            return (Duration::from_secs(5), None);
        }
        let wait = if self.watching {
            Duration::from_secs(1)
        } else if self.state.is_some() {
            Duration::from_millis(1500)
        } else {
            // A player started elsewhere (`/gentle:music` in a terminal) shows up.
            Duration::from_secs(4)
        };
        (wait, Some("status"))
    }

    fn apply(
        &mut self,
        result: Result<Option<MusicState>, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let before = (self.state.is_some(), self.playing());
        let mut changed = false;
        match result {
            Ok(Some(state)) => {
                let volume = (state.volume * 100.).round();
                let slider = self.volume.read(cx).value().start();
                let settling = self.volume_in_flight
                    || self.volume_pending.is_some()
                    || self
                        .volume_touched
                        .is_some_and(|at| at.elapsed() < VOLUME_SETTLE);
                if !self.sliding && !settling && (slider - volume).abs() >= 1. {
                    self.volume
                        .update(cx, |s, cx| s.set_value(volume, window, cx));
                }
                changed |= self.state.as_ref() != Some(&state);
                let audible = state.audible.as_ref();
                self.shelf
                    .pending_groove
                    .take_if(|pending| !audible.is_some_and(|audible| pending.waits(audible)));
                self.state = Some(state);
            }
            Ok(None) => {
                changed = self.state.is_some();
                self.state = None;
                // The player this app started is gone (nothing is still
                // starting it): one that shows up later isn't ours to stop.
                if self.job.is_none() {
                    self.started_here = false;
                }
            }
            Err(error) => {
                let note = Some((error, false));
                changed = self.note != note;
                self.note = note;
            }
        }
        if before != (self.state.is_some(), self.playing()) {
            cx.emit(MusicChanged);
        }
        // Listing them needs a player.
        if !before.0 {
            self.read_cli_grooves(cx);
        }
        // Polls mostly bring the same state: redraw only for news.
        if changed {
            cx.notify();
        }
    }

    /// A control (`toggle`, `next`, `stop`, `volume`), answered with the new
    /// state.
    fn send(
        &mut self,
        action: &'static str,
        value: Option<String>,
        shell: Option<PathBuf>,
        timeout: Duration,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(
                    async move { run_request(action, value.as_deref(), shell.as_deref(), timeout) },
                )
                .await;
            let _ = this.update_in(cx, |this, window, cx| this.apply(result, window, cx));
        })
        .detach();
    }

    /// The user moved the volume. Through the CLI each request is a whole
    /// process (about half a second), so a drag never queues one per step: one
    /// request runs at a time and, when it ends, the latest value (if it
    /// changed) goes next.
    fn set_volume(&mut self, percent: u32, cx: &mut Context<Self>) {
        self.volume_touched = Some(Instant::now());
        self.volume_pending = Some(percent);
        if !self.volume_in_flight {
            self.flush_volume(cx);
        }
    }

    fn flush_volume(&mut self, cx: &mut Context<Self>) {
        let Some(percent) = self.volume_pending.take() else {
            return;
        };
        self.volume_in_flight = true;
        cx.spawn(async move |this, cx| {
            let value = percent.to_string();
            let result = cx
                .background_executor()
                .spawn(async move { run_request("volume", Some(&value), None, CONTROL_TIMEOUT) })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.volume_in_flight = false;
                this.volume_touched = Some(Instant::now());
                if this.volume_pending.is_some() {
                    // A newer value is waiting: this answer is already stale.
                    this.flush_volume(cx);
                } else {
                    this.apply(result, window, cx);
                }
            });
        })
        .detach();
    }

    fn send_status(&mut self, cx: &mut Context<Self>) {
        self.send("status", None, None, CONTROL_TIMEOUT, cx);
    }

    pub fn toggle(&mut self, cx: &mut Context<Self>) {
        self.send("toggle", None, None, CONTROL_TIMEOUT, cx);
    }

    pub fn next(&mut self, cx: &mut Context<Self>) {
        self.send("next", None, None, CONTROL_TIMEOUT, cx);
    }

    /// The app is quitting: stop the music it started, even before a poll
    /// saw it play. A player started elsewhere (`/gentle:music` in a
    /// terminal) keeps playing. Blocking, but one bounded request.
    pub fn shutdown(&self) {
        if self.started_here {
            let _ = run_request("stop", None, None, CONTROL_TIMEOUT);
        }
    }

    pub fn stop(&mut self, cx: &mut Context<Self>) {
        self.note = None;
        self.send("stop", None, None, CONTROL_TIMEOUT, cx);
    }

    /// Send what the mood field says, and clear it.
    fn submit_mood(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.mood.read(cx).value().trim().to_string();
        if text.is_empty() || self.job.is_some() {
            return;
        }
        self.mood.update(cx, |s, cx| s.set_value("", window, cx));
        self.set_mood(text, cx);
    }

    /// Start the player (the default lo-fi piece).
    pub fn start(&mut self, cx: &mut Context<Self>) {
        self.run_job(Job::Starting, vec![Request::slow("start")], false, cx);
    }

    /// Recompose to `mood` (starting the player when nothing plays).
    pub fn set_mood(&mut self, mood: String, cx: &mut Context<Self>) {
        // In a backend the player runs there, with its login PATH: its
        // `gentle-shell` reads the mood.
        let shell = if crate::features::backend::saved() != Backend::Local {
            PathBuf::from("gentle-shell")
        } else {
            let Ok(spec) = pi_rpc::resolve_backend(&std::env::temp_dir()) else {
                self.note = Some((language::text(cx, "music.install_first"), false));
                cx.notify();
                return;
            };
            spec.launcher
        };
        let mut requests = Vec::new();
        // A mood applied to nothing starts the player first: `ctl mood` only
        // attaches to a running one, while `ctl start` is the one that may
        // spawn.
        if self.state.is_none() {
            requests.push(Request::slow("start"));
        }
        requests.push(Request {
            action: "mood",
            value: Some(mood.clone()),
            shell: Some(shell),
            timeout: SLOW_TIMEOUT,
        });
        self.run_job(Job::Composing(mood), requests, true, cx);
    }

    fn run_job(
        &mut self,
        job: Job,
        requests: Vec<Request>,
        note_on_success: bool,
        cx: &mut Context<Self>,
    ) {
        if self.job.is_some() {
            return;
        }
        // Starting (or a mood with nothing playing) makes the player ours.
        if self.state.is_none() {
            self.started_here = true;
        }
        self.job = Some(job);
        self.note = None;
        cx.notify();
        self._job = cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let mut last: Result<Option<MusicState>, String> = Ok(None);
                    for request in requests {
                        last = run_request(
                            request.action,
                            request.value.as_deref(),
                            request.shell.as_deref(),
                            request.timeout,
                        );
                        if last.is_err() {
                            break;
                        }
                    }
                    last
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.job = None;
                this.note = match &result {
                    Ok(Some(state)) if note_on_success => Some((
                        format!(
                            "{} {}",
                            language::text(cx, "music.now_playing.prefix"),
                            state.name
                        ),
                        true,
                    )),
                    Ok(_) => None,
                    Err(error) => Some((error.clone(), false)),
                };
                // Show the new piece now rather than at the next slow poll.
                this.send_status(cx);
                this.read_cli_grooves(cx);
                cx.notify();
            });
        });
    }
}
