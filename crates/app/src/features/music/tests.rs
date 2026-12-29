//! The player as a person uses it, over a stand-in gentle-stream: a script
//! for its `ctl` and a thread behind its socket. Each test runs in a process
//! of its own, with its own homes, so it never meets the user's music.

use std::os::unix::fs::PermissionsExt as _;
use std::os::unix::net::UnixListener;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use gentle_core::music::wire;
use gpui_kit::component::WindowExt as _;
use gpui_kit::{
    AppContext as _, Bounds, Context, Entity, IntoElement, Modifiers, ParentElement as _, Render,
    Styled as _, TestAppContext, VisualTestContext, Window, WindowBounds, WindowOptions, div,
    point, px, size,
};
use serde_json::{Value, json};

use super::library::Tab;
use super::{Backend, Music, socket, socket_request, title_button};
use crate::features::workspace::isolate_test_homes;
use crate::shared::language;

#[test]
fn only_a_local_player_is_reached_over_its_socket() {
    let wsl = Backend::Wsl {
        distro: "Ubuntu".into(),
    };
    for (action, value) in [
        ("status", None),
        ("toggle", None),
        ("volume", Some("60")),
        ("groove", Some("bossa")),
    ] {
        let local = socket_request(&Backend::Local, action, value);
        assert!(local.is_some(), "{action}");
        assert_eq!(socket_request(&wsl, action, value), None, "{action}");
    }
    assert_eq!(socket_request(&Backend::Local, "start", None), None);
    assert_eq!(socket_request(&Backend::Local, "mood", Some("rain")), None);
}

/// A gentle-stream that isn't one: `ctl ACTION` prints what the test wrote
/// for it, or fails as an engine without the action does, and is logged.
struct Engine {
    root: PathBuf,
    /// Short: a socket's path has a limit.
    runtime: PathBuf,
    state: Arc<Mutex<Value>>,
    asked: Arc<Mutex<Vec<Value>>>,
}

impl Engine {
    /// Installed, with nothing playing.
    fn new() -> Self {
        let app = PathBuf::from(std::env::var_os("GENTLE_SHELL_GPUI_DATA_DIR").unwrap());
        Self::installed_in(app.join("toolchain/music/bin"))
    }

    fn installed_in(bin: PathBuf) -> Self {
        let root = std::env::temp_dir();
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::create_dir_all(root.join("answers")).unwrap();
        let program = bin.join("gentle-stream");
        let script = format!(
            "#!/bin/sh\necho \"$*\" >> '{0}/log'\nif [ -f '{0}/answers/'\"$2\" ]; then \
             /bin/cat '{0}/answers/'\"$2\"; else echo \"invalid choice: $2\" >&2; exit 2; fi\n",
            root.display()
        );
        std::fs::write(&program, script).unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o700)).unwrap();
        let runtime = PathBuf::from(format!("/tmp/gsm-ui-{}", std::process::id()));
        std::fs::create_dir_all(runtime.join("gentle-stream")).unwrap();
        // SAFETY: this process runs only this test, before any other thread
        // reads the environment.
        unsafe { std::env::set_var("XDG_RUNTIME_DIR", &runtime) };
        let engine = Self {
            root,
            runtime,
            state: Default::default(),
            asked: Default::default(),
        };
        engine.answer("status", json!({"ok": true, "running": false}));
        engine
    }

    fn answer(&self, action: &str, answer: Value) {
        let file = self.root.join("answers").join(action);
        std::fs::write(file, answer.to_string()).unwrap();
    }

    /// Answer every library action with `library`.
    fn keeps(&self, library: &Value) {
        for action in [
            "library",
            "save",
            "rename",
            "delete",
            "playlist-add",
            "playlist-remove",
            "playlist-delete",
        ] {
            self.answer(action, library.clone());
        }
    }

    /// Play `state` behind the socket from now on.
    fn plays(&self, state: Value) {
        let playing = !self.state.lock().unwrap().is_null();
        *self.state.lock().unwrap() = state;
        if playing {
            return;
        }
        let dir = self.runtime.join("gentle-stream");
        std::fs::write(dir.join("authkey"), socket::tests::KEY).unwrap();
        let listener = UnixListener::bind(dir.join("player.sock")).unwrap();
        let (state, asked) = (self.state.clone(), self.asked.clone());
        std::thread::spawn(move || {
            while let Some(mut stream) = socket::tests::accept(&listener, &socket::tests::KEY) {
                while let Ok(request) = wire::read_frame(&mut stream, 1024) {
                    let request = serde_json::from_slice(&request).unwrap();
                    asked.lock().unwrap().push(request);
                    let answer = json!({"ok": true, "state": *state.lock().unwrap()});
                    wire::write_frame(&mut stream, answer.to_string().as_bytes()).unwrap();
                }
            }
        });
    }

    /// The `ctl` actions run since the last look, without the status one that
    /// finds the player.
    fn ran(&self) -> Vec<String> {
        let log = self.root.join("log");
        let ran = std::fs::read_to_string(&log).unwrap_or_default();
        let _ = std::fs::remove_file(log);
        ran.lines()
            .filter(|line| *line != "ctl status --json")
            .map(str::to_string)
            .collect()
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.runtime);
    }
}

/// af48631's and v0.2.0's state: `now` without a seed.
fn old_state() -> Value {
    let style = json!({"name": "Café Rain", "genre": "lofi", "mood": "rain"});
    json!({"playing": true, "volume": 0.8, "now": {"style": style, "piece": 1, "bar": 2},
        "style": style})
}

fn state(seed: u32, groove: &str) -> Value {
    let mut state = old_state();
    state["style"]["groove"] = groove.into();
    state["now"] = json!({"style": state["style"], "seed": seed, "engine": "0.3.0",
        "playlist": null, "groove": groove, "grooves": [
            {"name": "boom-bap", "description": "classic head-nod: snare on 2 and 4, syncopated kick with the bass locked to it, chord stabs"},
            {"name": "bossa", "description": "rim clave instead of a snare, running shaker"}]});
    state
}

fn piece(id: &str, name: &str, seed: u32) -> Value {
    json!({"id": id, "name": name, "mood": "rain", "seed": seed, "engine": "0.3.0",
        "style": {"name": name, "genre": "lofi", "mood": "rain", "groove": "boom-bap"},
        "saved_at": "2026-12-29T18:28:30+00:00"})
}

fn library(pieces: &[Value], playlists: Value) -> Value {
    json!({"ok": true, "pieces": pieces, "playlists": playlists})
}

/// The title bar's end, with the player's button in it.
struct Bar(Entity<Music>);

impl Render for Bar {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let button = title_button(&self.0, cx);
        div()
            .size_full()
            .flex()
            .justify_end()
            .items_start()
            .children(button)
    }
}

/// The player, found and in a window, with what plays already known.
fn player(cx: &mut TestAppContext) -> (Entity<Music>, VisualTestContext) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        crate::shared::themes::init(cx);
        crate::features::browser::init(cx);
    });
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
            point(px(0.), px(0.)),
            size(px(1000.), px(800.)),
        ))),
        ..Default::default()
    };
    let made = Arc::new(Mutex::new(None));
    let make = made.clone();
    let opening = cx.update(|cx| {
        gpui_kit::open_window(options, cx, move |window, cx| {
            let music = cx.new(|cx| Music::new(window, cx));
            *make.lock().unwrap() = Some(music.clone());
            cx.new(|_| Bar(music))
        })
    });
    let (window, _) = cx.foreground_executor().block_test(opening).unwrap();
    let mut cx = VisualTestContext::from_window(window, cx);
    let music = made.lock().unwrap().take().unwrap();
    draw(&mut cx);
    music.update(&mut cx, |music, cx| music.send_status(cx));
    draw(&mut cx);
    (music, cx)
}

fn draw(cx: &mut VisualTestContext) {
    for _ in 0..3 {
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
    }
}

fn open(music: &Entity<Music>, cx: &mut VisualTestContext) {
    cx.update(|window, cx| music.update(cx, |music, cx| music.set_open(true, window, cx)));
    draw(cx);
}

fn drawn(cx: &mut VisualTestContext, selector: &'static str) -> bool {
    cx.debug_bounds(selector).is_some()
}

fn click(cx: &mut VisualTestContext, selector: &'static str) {
    let at = cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("nothing drawn as {selector}"))
        .center();
    cx.simulate_click(at, Modifiers::none());
    draw(cx);
}

/// Where each entry is in a piece's menu.
const RENAME: usize = 1;
const ADD: usize = 2;
const EXPORT: usize = 3;
const DELETE: usize = 4;

/// Open the menu `more` and go down to its entry `at`, from 1.
fn menu(cx: &mut VisualTestContext, more: &'static str, at: usize) {
    click(cx, more);
    for _ in 0..at {
        press(cx, "down");
    }
    press(cx, "enter");
}

fn press(cx: &mut VisualTestContext, key: &str) {
    cx.simulate_keystrokes(key);
    draw(cx);
}

fn show_library(music: &Entity<Music>, cx: &mut VisualTestContext) {
    music.update(cx, |music, cx| music.show_tab(Tab::Library, cx));
    draw(cx);
}

fn note(music: &Entity<Music>, cx: &mut VisualTestContext) -> Option<(String, bool)> {
    music.read_with(cx, |music, _| music.note.clone())
}

#[gpui::test]
fn an_older_engine_shows_nothing_new(cx: &mut TestAppContext) {
    if isolate_test_homes("features::music::tests::an_older_engine_shows_nothing_new") {
        return;
    }
    let engine = Engine::new();
    let (music, mut cx) = player(cx);
    let nothing_new = |music: &Entity<Music>, cx: &mut VisualTestContext| {
        assert!(!music.read_with(cx, |music, _| music.keeps_pieces()));
        for new in ["music-save-unsaved", "music-export", "music-groove"] {
            assert!(!drawn(cx, new), "{new}");
        }
        assert_eq!(note(music, cx), None);
    };
    // Nothing plays: only asking tells, once.
    open(&music, &mut cx);
    assert!(drawn(&mut cx, "music-player"));
    assert_eq!(engine.ran(), ["ctl library --json"]);
    nothing_new(&music, &mut cx);
    cx.update(|window, cx| music.update(cx, |music, cx| music.set_open(false, window, cx)));
    open(&music, &mut cx);
    assert_eq!(engine.ran(), Vec::<String>::new());

    // What plays tells by itself.
    engine.plays(old_state());
    music.update(&mut cx, |music, cx| {
        music.shelf.forget_engine();
        music.send_status(cx)
    });
    cx.update(|window, cx| music.update(cx, |music, cx| music.set_open(false, window, cx)));
    draw(&mut cx);
    open(&music, &mut cx);
    assert!(music.read_with(&cx, |music, _| music.playing()));
    assert_eq!(engine.ran(), Vec::<String>::new());
    nothing_new(&music, &mut cx);
}

#[gpui::test]
fn saving_keeps_the_piece_and_says_so(cx: &mut TestAppContext) {
    if isolate_test_homes("features::music::tests::saving_keeps_the_piece_and_says_so") {
        return;
    }
    let engine = Engine::new();
    engine.plays(state(7, "boom-bap"));
    engine.keeps(&library(&[], json!([])));
    let (music, mut cx) = player(cx);
    open(&music, &mut cx);
    assert_eq!(engine.ran(), ["ctl library --json"]);

    engine.answer("save", library(&[piece("a", "Café Rain", 7)], json!([])));
    click(&mut cx, "music-save-unsaved");
    assert_eq!(engine.ran(), ["ctl save --json"]);
    assert!(drawn(&mut cx, "music-save-saved"));
    assert_eq!(
        note(&music, &mut cx),
        Some(("Saved “Café Rain”".into(), true))
    );
    // It is kept already.
    click(&mut cx, "music-save-saved");
    assert_eq!(engine.ran(), Vec::<String>::new());

    // The next piece isn't, and an error leaves it so.
    engine.plays(state(8, "boom-bap"));
    music.update(&mut cx, |music, cx| music.send_status(cx));
    draw(&mut cx);
    let error = json!({"code": "unavailable", "message": "the library cannot be written"});
    engine.answer("save", json!({"ok": false, "error": error}));
    click(&mut cx, "music-save-unsaved");
    assert!(drawn(&mut cx, "music-save-unsaved"));
    let said = Some(("the library cannot be written".into(), false));
    assert_eq!(note(&music, &mut cx), said);
}

#[gpui::test]
fn a_chosen_groove_waits_for_the_player(cx: &mut TestAppContext) {
    if isolate_test_homes("features::music::tests::a_chosen_groove_waits_for_the_player") {
        return;
    }
    let engine = Engine::new();
    engine.plays(state(7, "boom-bap"));
    engine.keeps(&library(&[], json!([])));
    let (music, mut cx) = player(cx);
    open(&music, &mut cx);
    engine.ran();
    click(&mut cx, "music-groove");
    assert!(drawn(&mut cx, "music-groove-card"));
    // From the one that plays to the next one.
    cx.simulate_keystrokes("down enter");
    draw(&mut cx);
    assert!(!drawn(&mut cx, "music-groove-card"));
    let last = engine.asked.lock().unwrap().last().cloned().unwrap();
    assert_eq!(last, json!({"cmd": "set_groove", "groove": "bossa"}));
    assert_eq!(engine.ran(), Vec::<String>::new());
    // Still the old one until the next bar.
    assert!(drawn(&mut cx, "music-groove-pending"));
    engine.plays(state(7, "bossa"));
    music.update(&mut cx, |music, cx| music.send_status(cx));
    draw(&mut cx);
    assert!(!drawn(&mut cx, "music-groove-pending"));
    assert!(drawn(&mut cx, "music-groove"));

    // A genre without grooves has nothing to choose.
    let mut jazz = state(9, "");
    jazz["now"]["grooves"] = json!([]);
    engine.plays(jazz);
    music.update(&mut cx, |music, cx| music.send_status(cx));
    draw(&mut cx);
    assert!(!drawn(&mut cx, "music-groove"));
    assert!(drawn(&mut cx, "music-export"));
}

#[gpui::test]
fn the_library_names_groups_and_deletes(cx: &mut TestAppContext) {
    if isolate_test_homes("features::music::tests::the_library_names_groups_and_deletes") {
        return;
    }
    let engine = Engine::new();
    engine.keeps(&library(&[], json!([])));
    let (music, mut cx) = player(cx);
    open(&music, &mut cx);
    show_library(&music, &mut cx);
    assert!(drawn(&mut cx, "music-library-empty"));

    let pieces = [piece("a", "Late café", 7), piece("b", "Dawn", 8)];
    let night = json!([{"name": "Night work", "pieces": ["a"]}]);
    engine.keeps(&library(&pieces, night));
    music.update(&mut cx, |music, cx| music.show_tab(Tab::Now, cx));
    engine.ran();
    show_library(&music, &mut cx);
    // Opening it reads it again.
    assert_eq!(engine.ran(), ["ctl library --json"]);
    assert!(!drawn(&mut cx, "music-library-empty"));

    // A new name, that may look like an option.
    menu(&mut cx, "music-piece-more-0", RENAME);
    assert!(drawn(&mut cx, "music-naming"));
    let all = if cfg!(target_os = "macos") {
        "cmd-a"
    } else {
        "ctrl-a"
    };
    cx.simulate_keystrokes(all);
    cx.simulate_input("--force");
    cx.simulate_keystrokes("enter");
    draw(&mut cx);
    assert_eq!(engine.ran(), ["ctl rename --json -- a --force"]);
    assert!(!drawn(&mut cx, "music-naming"));

    // A name it refuses stays there to be fixed, and Escape leaves only it.
    let error = json!({"code": "invalid_request", "message": "The name is too long."});
    engine.answer("rename", json!({"ok": false, "error": error}));
    menu(&mut cx, "music-piece-more-0", RENAME);
    cx.simulate_keystrokes("enter");
    draw(&mut cx);
    assert!(drawn(&mut cx, "music-naming"));
    let said = Some(("The name is too long.".into(), false));
    assert_eq!(note(&music, &mut cx), said);
    cx.simulate_keystrokes("escape");
    draw(&mut cx);
    assert!(!drawn(&mut cx, "music-naming"));
    assert!(drawn(&mut cx, "music-player"));
    engine.ran();

    // Into a playlist there is, and into a new one.
    menu(&mut cx, "music-piece-more-1", ADD);
    press(&mut cx, "enter");
    assert_eq!(engine.ran(), ["ctl playlist-add --json -- b Night work"]);
    menu(&mut cx, "music-piece-more-1", ADD);
    press(&mut cx, "down");
    press(&mut cx, "enter");
    cx.simulate_input("Focus");
    cx.simulate_keystrokes("enter");
    draw(&mut cx);
    assert_eq!(engine.ran(), ["ctl playlist-add --json -- b Focus"]);

    // Out of a playlist.
    click(&mut cx, "music-playlist-fold-0");
    click(&mut cx, "music-listed-remove-0-0");
    assert_eq!(engine.ran(), ["ctl playlist-remove --json -- a Night work"]);

    // Deleting asks first, with the player out of its way until it closes.
    let asking = |cx: &mut VisualTestContext| cx.update(|window, cx| window.has_active_dialog(cx));
    menu(&mut cx, "music-playlist-more-0", 1);
    assert!(asking(&mut cx));
    assert!(!drawn(&mut cx, "music-player"));
    cx.simulate_keystrokes("escape");
    draw(&mut cx);
    assert!(!asking(&mut cx));
    assert!(drawn(&mut cx, "music-piece-more-0"));
    assert_eq!(engine.ran(), Vec::<String>::new());
    for (more, delete, ran) in [
        (
            "music-playlist-more-0",
            1,
            "ctl playlist-delete --json -- Night work",
        ),
        ("music-piece-more-0", DELETE, "ctl delete --json -- a"),
    ] {
        menu(&mut cx, more, delete);
        assert!(asking(&mut cx));
        assert!(!drawn(&mut cx, "music-player"));
        cx.simulate_keystrokes("enter");
        draw(&mut cx);
        assert!(!asking(&mut cx));
        assert_eq!(engine.ran(), [ran]);
        assert!(drawn(&mut cx, "music-player"));
    }
}

#[gpui::test]
fn playing_a_saved_piece_starts_the_player_first(cx: &mut TestAppContext) {
    if isolate_test_homes("features::music::tests::playing_a_saved_piece_starts_the_player_first") {
        return;
    }
    let engine = Engine::new();
    let pieces = [piece("a", "Late café", 7)];
    engine.keeps(&library(
        &pieces,
        json!([{"name": "-night", "pieces": ["a"]}]),
    ));
    let playing = json!({"ok": true, "running": true, "playing": true, "volume": 80,
        "name": "Late café", "genre": "lofi", "mood": "rain"});
    for action in ["start", "play-piece", "play-playlist"] {
        engine.answer(action, playing.clone());
    }
    let (music, mut cx) = player(cx);
    open(&music, &mut cx);
    show_library(&music, &mut cx);
    engine.ran();
    click(&mut cx, "music-piece-play-0");
    assert_eq!(
        engine.ran(),
        ["ctl start --json", "ctl play-piece --json -- a"]
    );
    assert!(music.read_with(&cx, |music, _| music.job.is_none()));

    engine.plays(state(7, "boom-bap"));
    music.update(&mut cx, |music, cx| music.send_status(cx));
    draw(&mut cx);
    click(&mut cx, "music-playlist-play-0");
    assert_eq!(engine.ran(), ["ctl play-playlist --json -- -night"]);
}

#[gpui::test]
fn exporting_asks_where_and_replaces_only_what_the_dialog_did(cx: &mut TestAppContext) {
    if isolate_test_homes(
        "features::music::tests::exporting_asks_where_and_replaces_only_what_the_dialog_did",
    ) {
        return;
    }
    let engine = Engine::new();
    engine.plays(state(7, "boom-bap"));
    engine.keeps(&library(&[piece("a", "Late café", 9)], json!([])));
    let target = engine.root.join("Out.wav");
    let file = target.display().to_string();
    let wrote = json!({"ok": true, "file": file, "name": "x", "seconds": 90});
    engine.answer("export", wrote);
    let (music, mut cx) = player(cx);
    open(&music, &mut cx);
    engine.ran();

    // What you hear.
    click(&mut cx, "music-export");
    assert!(cx.did_prompt_for_new_path());
    cx.simulate_new_path_selection(|_| Some(target.clone()));
    draw(&mut cx);
    assert_eq!(engine.ran(), [format!("ctl export --json -o {file}")]);
    let done = Some((format!("Exported to {file}"), true));
    assert_eq!(note(&music, &mut cx), done);

    // A saved piece, over a file that is there.
    std::fs::write(&target, "old").unwrap();
    show_library(&music, &mut cx);
    engine.ran();
    menu(&mut cx, "music-piece-more-0", EXPORT);
    cx.simulate_new_path_selection(|_| Some(target.clone()));
    draw(&mut cx);
    let force = format!("ctl export --json -o {file} --force -- a");
    assert_eq!(engine.ran(), [force]);

    // Another piece came while the dialog was open: it isn't exported under
    // the first one's name.
    music.update(&mut cx, |music, cx| music.show_tab(Tab::Now, cx));
    draw(&mut cx);
    click(&mut cx, "music-export");
    engine.plays(state(8, "boom-bap"));
    cx.simulate_new_path_selection(|_| Some(target.clone()));
    draw(&mut cx);
    assert_eq!(engine.ran(), Vec::<String>::new());
    assert!(matches!(note(&music, &mut cx), Some((_, false))));
    assert!(music.read_with(&cx, |music, _| music.shelf.exporting.is_none()));

    // Cancelled.
    click(&mut cx, "music-export");
    cx.simulate_new_path_selection(|_| None);
    draw(&mut cx);
    assert_eq!(engine.ran(), Vec::<String>::new());
}

/// In a backend (WSL, a command) everything is the CLI's, whose snapshot
/// tells neither the piece nor its groove.
#[gpui::test]
fn a_player_in_a_backend_keeps_pieces_over_the_cli(cx: &mut TestAppContext) {
    if isolate_test_homes("features::music::tests::a_player_in_a_backend_keeps_pieces_over_the_cli")
    {
        return;
    }
    let home = PathBuf::from(std::env::var_os("HOME").unwrap());
    let engine = Engine::installed_in(home.join(".local/share/gentle-shell-gpui/music/bin"));
    crate::features::backend::save(&Backend::Command {
        prefix: ["/usr/bin/env", "PATH=/usr/bin:/bin"]
            .map(String::from)
            .into(),
    })
    .unwrap();
    let playing = json!({"ok": true, "running": true, "playing": true, "volume": 80,
        "name": "Late café", "genre": "lofi", "mood": "rain"});
    engine.answer("status", playing.clone());
    engine.keeps(&library(&[piece("a", "Late café", 7)], json!([])));
    let grooves = |current: &str| {
        let choices = &state(7, "")["now"]["grooves"];
        json!({"ok": true, "genre": "lofi", "groove": current, "grooves": choices})
    };
    engine.answer("grooves", grooves("boom-bap"));
    engine.answer("groove", grooves("bossa"));
    let (music, mut cx) = player(cx);
    open(&music, &mut cx);
    assert_eq!(engine.ran(), ["ctl library --json", "ctl grooves --json"]);
    assert!(drawn(&mut cx, "music-groove"));
    assert!(!drawn(&mut cx, "music-export"));

    click(&mut cx, "music-groove");
    cx.simulate_keystrokes("down enter");
    draw(&mut cx);
    assert_eq!(engine.ran(), ["ctl groove --json -- bossa"]);
    let chosen = music.read_with(&cx, |music, _| music.grooves().unwrap().current.clone());
    assert_eq!(chosen.as_deref(), Some("bossa"));
    assert!(engine.asked.lock().unwrap().is_empty());

    click(&mut cx, "music-save-unsaved");
    assert_eq!(engine.ran(), ["ctl save --json"]);
    assert_eq!(
        note(&music, &mut cx),
        Some(("Saved “Late café”".into(), true))
    );

    // A saved piece still exports: the backend is told its own path.
    let target = engine.root.join("Out.wav");
    let file = target.display().to_string();
    engine.answer(
        "export",
        json!({"ok": true, "file": file, "name": "x", "seconds": 90}),
    );
    show_library(&music, &mut cx);
    engine.ran();
    menu(&mut cx, "music-piece-more-0", EXPORT);
    cx.simulate_new_path_selection(|_| Some(target.clone()));
    draw(&mut cx);
    assert_eq!(engine.ran(), [format!("ctl export --json -o {file} -- a")]);

    // A player that starts with the popover open tells its grooves too.
    let answers = |state: Value, cx: &mut VisualTestContext| {
        engine.answer("status", state);
        music.update(cx, |music, cx| music.send_status(cx));
        draw(cx);
    };
    answers(json!({"ok": true, "running": false}), &mut cx);
    engine.ran();
    answers(playing, &mut cx);
    assert_eq!(engine.ran(), ["ctl grooves --json"]);
}

/// Every size: the player stays in the window, its controls in the player,
/// and what doesn't fit scrolls.
#[gpui::test]
fn the_player_fits_the_window_at_every_size(cx: &mut TestAppContext) {
    if isolate_test_homes("features::music::tests::the_player_fits_the_window_at_every_size") {
        return;
    }
    let engine = Engine::new();
    engine.plays(state(7, "boom-bap"));
    let name = "A piece with quite a long name for it";
    let pieces: Vec<Value> = (0..40)
        .map(|at| piece(&format!("p{at}"), name, 100 + at))
        .collect();
    let lists = json!([{"name": "A playlist with a rather long name too", "pieces": ["p0", "p1"]}]);
    engine.keeps(&library(&pieces, lists));
    let (music, mut cx) = player(cx);
    open(&music, &mut cx);
    let inside = |cx: &mut VisualTestContext, selector: &'static str| {
        let player = cx.debug_bounds("music-player").unwrap();
        let bounds = cx.debug_bounds(selector).expect(selector);
        assert!(
            bounds.left() >= player.left() && bounds.right() <= player.right(),
            "{selector}: {bounds:?} in {player:?}"
        );
    };
    for language in ["en", "es"] {
        cx.update(|_, cx| language::use_for_test(language, cx));
        for scale in [0.8, 1., 1.5] {
            cx.update(|_, cx| {
                gpui_kit::component::Theme::global_mut(cx).font_size = px(16. * scale)
            });
            // The smallest window the app allows, and a wide one.
            for (width, height) in [(720., 480.), (1600., 1000.)] {
                cx.simulate_resize(size(px(width), px(height)));
                for tab in [Tab::Now, Tab::Library] {
                    music.update(&mut cx, |music, cx| music.show_tab(tab, cx));
                    draw(&mut cx);
                    let player = cx.debug_bounds("music-player").unwrap();
                    let at = format!("{language} {scale} {width}x{height} {tab:?}: {player:?}");
                    assert!(
                        player.left() >= px(0.) && player.right() <= px(width),
                        "{at}"
                    );
                    assert!(player.bottom() <= px(height), "{at}");
                    if tab == Tab::Now {
                        for control in ["music-save-unsaved", "music-groove", "music-export"] {
                            inside(&mut cx, control);
                        }
                        // One line, side by side.
                        let groove = cx.debug_bounds("music-groove").unwrap();
                        let export = cx.debug_bounds("music-export").unwrap();
                        assert!(groove.right() <= export.left(), "{at}");
                    } else {
                        for control in ["music-piece-play-0", "music-piece-more-0"] {
                            inside(&mut cx, control);
                        }
                        inside(&mut cx, "music-playlist-fold-0");
                        let content = cx.debug_bounds("music-body-content").unwrap();
                        assert!(content.size.height > player.size.height, "{at}");
                    }
                }
            }
        }
    }
}
