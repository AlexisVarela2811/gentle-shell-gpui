//! What a gentle-stream with a library adds to the player: keeping the piece
//! you hear, playlists, exports and the choice of groove. Each action is one
//! `ctl … --json` process, except a local groove, which goes over the socket.
//! The library is read when the player or its Library opens and comes back
//! with every change; nothing polls it.

use gentle_core::music::library::{
    self, Audible, Grooves, Library, PendingGroove, parse_export, parse_grooves, parse_library,
};
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::button::ButtonVariant;
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::*;

use super::{
    CONTROL_TIMEOUT, Job, Music, MusicChanged, Request, SLOW_TIMEOUT, client, run_request, setup,
};
use crate::features::backend;
use crate::shared::language;
use gentle_core::backend::Backend;

/// What the player shows under its header.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Tab {
    Now,
    Library,
}

/// What a name typed in the library is for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Naming {
    /// This piece's own.
    Piece(String),
    /// A new playlist with this piece.
    Playlist(String),
}

/// What a confirmation is about.
#[derive(Clone, Debug)]
pub(super) enum Doomed {
    Piece { id: String, name: String },
    Playlist { name: String },
}

/// The library side of the player.
pub(super) struct Shelf {
    pub(super) tab: Tab,
    /// `None` until it is read.
    pub(super) library: Option<Library>,
    /// What the last library action showed of the engine
    /// (`library::keeps_pieces`).
    told: Option<bool>,
    /// A library action runs: the next one waits for its answer.
    pub(super) changing: bool,
    /// The file being exported, by its piece's name.
    pub(super) exporting: Option<String>,
    /// A local groove the player hasn't got to yet.
    pub(super) pending_groove: Option<PendingGroove>,
    /// The grooves of a player asked over the CLI, whose state has none.
    cli_grooves: Option<Grooves>,
    pub(super) naming: Option<(Naming, Entity<InputState>, Subscription)>,
    /// The playlist showing its pieces.
    pub(super) unfolded: Option<String>,
    /// A confirmation is open: the player, which would cover it, waits.
    pub(super) confirming: bool,
    pub(super) scroll: ScrollHandle,
    /// Takes the keyboard back from a name field.
    pub(super) focus: FocusHandle,
}

impl Shelf {
    pub(super) fn new(cx: &mut App) -> Self {
        Self {
            tab: Tab::Now,
            library: None,
            told: None,
            changing: false,
            exporting: None,
            pending_groove: None,
            cli_grooves: None,
            naming: None,
            unfolded: None,
            confirming: false,
            scroll: ScrollHandle::new(),
            focus: cx.focus_handle(),
        }
    }

    /// Another player may be installed now.
    pub(super) fn forget_engine(&mut self) {
        self.told = None;
        self.library = None;
        self.cli_grooves = None;
    }
}

/// The player is only reached through the CLI: in a backend, or on Windows.
/// Its state never says which piece plays.
fn over_cli() -> bool {
    !cfg!(unix) || backend::saved() != Backend::Local
}

/// One library action against the resolved player. Blocking.
fn call<T>(
    action: &str,
    options: &[&str],
    values: &[&str],
    parse: client::Parse<T>,
) -> Result<T, client::Error> {
    let player = setup::player().ok_or(client::Error::NoPlayer)?;
    let args = library::args(action, options, values);
    client::call(&player, &args, SLOW_TIMEOUT, parse)
}

impl Music {
    /// The engine keeps pieces, so saving, the library, exports and grooves
    /// show.
    pub(super) fn keeps_pieces(&self) -> bool {
        library::keeps_pieces(self.state.as_ref(), over_cli(), self.shelf.told)
    }

    pub(super) fn audible(&self) -> Option<&Audible> {
        self.state.as_ref()?.audible.as_ref()
    }

    /// What you hear is in the library.
    pub(super) fn is_saved(&self) -> bool {
        let library = self.shelf.library.as_ref();
        library
            .zip(self.audible())
            .is_some_and(|(library, audible)| library.saved(audible).is_some())
    }

    /// The grooves to choose from, when the genre you hear has some.
    pub(super) fn grooves(&self) -> Option<&Grooves> {
        let grooves = match self.audible() {
            Some(audible) => Some(&audible.grooves),
            None => self.shelf.cli_grooves.as_ref(),
        };
        grooves.filter(|grooves| self.state.is_some() && !grooves.choices.is_empty())
    }

    /// The player opened: read the library once, which also tells whether the
    /// engine has one, unless what plays already said it doesn't.
    pub(super) fn opened(&mut self, cx: &mut Context<Self>) {
        let old = self.shelf.told == Some(false)
            || (!over_cli() && self.state.is_some() && self.audible().is_none());
        if old {
            return;
        }
        if self.shelf.library.is_none() || self.shelf.tab == Tab::Library {
            self.read_library(cx);
        } else {
            self.read_cli_grooves(cx);
        }
    }

    pub(super) fn show_tab(&mut self, tab: Tab, cx: &mut Context<Self>) {
        if self.shelf.tab == tab {
            return;
        }
        self.shelf.tab = tab;
        self.shelf.naming = None;
        self.shelf.scroll.set_offset(Point::default());
        if tab == Tab::Library {
            self.read_library(cx);
        }
        cx.notify();
    }

    fn read_library(&mut self, cx: &mut Context<Self>) {
        self.change("library", Vec::new(), |_, _| None, cx);
    }

    /// Run a library action and show the library it leaves; `said` is the
    /// note once it went well.
    fn change(
        &mut self,
        action: &'static str,
        values: Vec<String>,
        said: impl FnOnce(&Library, &App) -> Option<String> + 'static,
        cx: &mut Context<Self>,
    ) {
        if self.shelf.changing {
            return;
        }
        self.shelf.changing = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let values: Vec<&str> = values.iter().map(String::as_str).collect();
                    call(action, &[], &values, parse_library)
                })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.shelf.changing = false;
                match result {
                    Ok(library) => {
                        if action != "library" {
                            this.stop_naming(window, cx);
                        }
                        if let Some(said) = said(&library, cx) {
                            this.note = Some((said, true));
                        }
                        this.shelf.told = Some(true);
                        this.shelf.library = Some(library);
                        if action == "library" {
                            this.read_cli_grooves(cx);
                        }
                    }
                    Err(client::Error::Unknown(_)) => this.shelf.told = Some(false),
                    // It stopped meanwhile.
                    Err(client::Error::NoPlayer) => this.send_status(cx),
                    Err(client::Error::Failed(error)) => {
                        this.shelf.told = Some(true);
                        this.note = Some((error, false));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Keep the piece you hear.
    pub(super) fn save(&mut self, cx: &mut Context<Self>) {
        self.change(
            "save",
            Vec::new(),
            |library, cx| {
                let name = &library.pieces.last()?.name;
                Some(language::text(cx, "music.saved_note").replace("{name}", name))
            },
            cx,
        );
    }

    pub(super) fn add_to_playlist(&mut self, id: String, playlist: String, cx: &mut Context<Self>) {
        self.change("playlist-add", vec![id, playlist], |_, _| None, cx);
    }

    pub(super) fn take_from_playlist(
        &mut self,
        id: String,
        playlist: String,
        cx: &mut Context<Self>,
    ) {
        self.change("playlist-remove", vec![id, playlist], |_, _| None, cx);
    }

    /// Ask for a name, in a field where `naming`'s piece is.
    pub(super) fn start_naming(
        &mut self,
        naming: Naming,
        value: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let input = cx.new(|cx| {
            let placeholder = language::text(cx, "music.library.name_placeholder");
            InputState::new(window, cx)
                .placeholder(placeholder)
                .default_value(value)
        });
        let entered = cx.subscribe_in(&input, window, |this, _, event: &InputEvent, _, cx| {
            if let InputEvent::PressEnter { .. } = event {
                this.submit_name(cx);
            }
        });
        input.update(cx, |input, cx| input.focus(window, cx));
        self.shelf.naming = Some((naming, input, entered));
        cx.notify();
    }

    pub(super) fn stop_naming(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((_, input, _)) = self.shelf.naming.take() else {
            return;
        };
        if input.focus_handle(cx).is_focused(window) {
            self.shelf.focus.focus(window, cx);
        }
        cx.notify();
    }

    /// The field stays, with what it says, until the name is taken.
    pub(super) fn submit_name(&mut self, cx: &mut Context<Self>) {
        let Some((naming, input, _)) = &self.shelf.naming else {
            return;
        };
        let name = input.read(cx).value().trim().to_string();
        if name.is_empty() {
            return;
        }
        match naming.clone() {
            Naming::Piece(id) => self.change("rename", vec![id, name], |_, _| None, cx),
            Naming::Playlist(id) => self.add_to_playlist(id, name, cx),
        }
    }

    /// Ask before deleting, as the app does elsewhere.
    pub(super) fn confirm_delete(
        &mut self,
        doomed: Doomed,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (name, why) = match &doomed {
            Doomed::Piece { name, .. } => (name, "music.library.delete_piece_why"),
            Doomed::Playlist { name } => (name, "music.library.delete_playlist_why"),
        };
        let title = language::text(cx, "music.library.delete_title").replace("{name}", name);
        let why = language::text(cx, why);
        let ok = language::text(cx, "music.library.delete");
        self.shelf.confirming = true;
        cx.emit(MusicChanged);
        let this = cx.entity().downgrade();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let (deletes, closes, doomed) = (this.clone(), this.clone(), doomed.clone());
            alert
                .title(title.clone())
                .description(why.clone())
                .ok_text(ok.clone())
                .ok_variant(ButtonVariant::Danger)
                .show_cancel(true)
                .on_ok(move |_, _, cx| {
                    let doomed = doomed.clone();
                    let _ = deletes.update(cx, |this, cx| this.delete(doomed, cx));
                    true
                })
                .on_close(move |_, _, cx| {
                    let _ = closes.update(cx, |this, cx| {
                        this.shelf.confirming = false;
                        cx.emit(MusicChanged);
                    });
                })
        });
    }

    fn delete(&mut self, doomed: Doomed, cx: &mut Context<Self>) {
        let (action, value) = match doomed {
            Doomed::Piece { id, .. } => ("delete", id),
            Doomed::Playlist { name } => ("playlist-delete", name),
        };
        self.change(action, vec![value], |_, _| None, cx);
    }

    /// Play a saved piece (`play-piece` and its id) or a playlist
    /// (`play-playlist` and its name), starting the player when none runs.
    pub(super) fn play_saved(
        &mut self,
        action: &'static str,
        value: String,
        name: String,
        cx: &mut Context<Self>,
    ) {
        let mut requests = Vec::new();
        if self.state.is_none() {
            requests.push(Request::slow("start"));
        }
        requests.push(Request {
            value: Some(value),
            ..Request::slow(action)
        });
        self.run_job(Job::Playing(name), requests, false, cx);
    }

    /// Move the piece you hear to another groove, from its next bar.
    pub(super) fn choose_groove(&mut self, name: String, cx: &mut Context<Self>) {
        if over_cli() {
            return self.ask_cli_grooves(Some(name), cx);
        }
        let Some(audible) = self.audible() else {
            return;
        };
        self.shelf.pending_groove = Some(PendingGroove::new(&name, audible));
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { run_request("groove", Some(&name), None, CONTROL_TIMEOUT) })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                if result.is_err() {
                    this.shelf.pending_groove = None;
                }
                this.apply(result, window, cx);
            });
        })
        .detach();
    }

    /// The grooves of a player only the CLI reaches, read after what may
    /// have changed its genre.
    pub(super) fn read_cli_grooves(&mut self, cx: &mut Context<Self>) {
        if over_cli() && self.state.is_some() && self.shelf.told == Some(true) {
            self.ask_cli_grooves(None, cx);
        }
    }

    /// The CLI's snapshot has no grooves: its answer to choosing one, or to
    /// listing them, is all there is.
    fn ask_cli_grooves(&mut self, chosen: Option<String>, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    match chosen {
                        Some(name) => call("groove", &[], &[&name], parse_grooves),
                        None => call("grooves", &[], &[], parse_grooves),
                    }
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(grooves) => this.shelf.cli_grooves = Some(grooves),
                    Err(client::Error::Failed(error)) => this.note = Some((error, false)),
                    Err(_) => this.shelf.cli_grooves = None,
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Ask where, then write the audio file: a saved piece by its `id`, or
    /// the one you hear.
    pub(super) fn export(&mut self, name: String, id: Option<String>, cx: &mut Context<Self>) {
        if self.shelf.exporting.is_some() {
            return;
        }
        let heard = self.audible().cloned();
        // What you hear may end while the dialog is open; a saved one stays.
        let id = id.or_else(|| {
            let library = self.shelf.library.as_ref()?;
            Some(library.saved(heard.as_ref()?)?.id.clone())
        });
        let dir = dirs::audio_dir()
            .or_else(dirs::home_dir)
            .unwrap_or_default();
        let picked = cx.prompt_for_new_path(&dir, Some(&library::wav_name(&name)));
        let gone = language::text(cx, "music.export.gone");
        let unreachable = language::text(cx, "music.export.unreachable");
        cx.spawn(async move |this, cx| {
            let path = match picked.await {
                Ok(Ok(Some(path))) => path,
                Ok(Err(error)) => {
                    let _ = this.update(cx, |this, cx| {
                        this.note = Some((error.to_string(), false));
                        cx.notify();
                    });
                    return;
                }
                // Cancelled.
                _ => return,
            };
            // The dialog already asked about a file that is there now; one that
            // shows up later is refused.
            let replace = path.symlink_metadata().is_ok();
            let started = this.update(cx, |this, cx| {
                this.shelf.exporting = Some(name);
                this.note = None;
                cx.notify();
            });
            if started.is_err() {
                return;
            }
            let result = cx
                .background_executor()
                .spawn(async move {
                    if id.is_none() {
                        let state = run_request("status", None, None, CONTROL_TIMEOUT)?;
                        let now = state.and_then(|state| state.audible);
                        let same = heard.zip(now).is_some_and(|(a, b)| a.same_piece(&b));
                        if !same {
                            return Err(gone);
                        }
                    }
                    // Where the engine finds it: a drive is /mnt/c in WSL.
                    let shown = path.display().to_string();
                    let file = backend::saved().path(&shown).ok_or(unreachable)?;
                    let mut options = vec!["-o", &file];
                    if replace {
                        options.push("--force");
                    }
                    let values: Vec<&str> = id.as_deref().into_iter().collect();
                    match call("export", &options, &values, parse_export) {
                        Ok(()) => Ok(shown),
                        Err(client::Error::NoPlayer) => Err(gone),
                        Err(client::Error::Failed(e) | client::Error::Unknown(e)) => Err(e),
                    }
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.shelf.exporting = None;
                this.note = Some(match result {
                    Ok(file) => {
                        let done = language::text(cx, "music.export.done");
                        (done.replace("{file}", &file), true)
                    }
                    Err(error) => (error, false),
                });
                cx.notify();
            });
        })
        .detach();
    }
}
