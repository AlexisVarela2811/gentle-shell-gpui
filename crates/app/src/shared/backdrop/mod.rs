//! The active theme's backdrop, drawn behind the panes: a sky gradient, an
//! image (animated GIFs play) or a video, the layers the theme describes,
//! drawn on the GPU with the image's effects ([`gpu`]), and a scene, the theme's own
//! JavaScript run sandboxed in [`scene`]. The panes are glass, so it shows
//! through them at the window's transparency. The person's own picture or
//! video ([`custom`]) replaces the theme's.
//!
//! The scene and the video move only while the window is focused (or
//! behind it too, when the person keeps motion running:
//! [`animate_unfocused`]), and hold still with reduced motion or a speed of
//! 0. With the decorations hidden ([`ThemeDecorations`]) nothing draws and
//! no scene or video runs.

pub mod custom;
mod effects;
pub mod gpu;
pub mod model;
pub mod preview;
mod runner;
mod scene;
mod still;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

use gentle_core::backdrop_layout::{ease_offset, media_rect, parallax_offset};
use gentle_core::theme_decorations::{self, ThemeDecorations};
use gpui_kit::*;

use crate::platform::power::{self, Power};
use crate::platform::underlay::Underlay;
use crate::platform::video::{PlayOptions, VideoError, VideoFrame, VideoPlayer};
use crate::shared::rose::Rose;
use crate::shared::themes::Themes;
use crate::shared::ui;
pub use model::{Backdrop, SHARE_EXTENSION};
use model::{Fit, LayerSource, VideoSource};
use runner::{Pointer, Runner, RunnerSetup, Status, Wish};
pub use scene::AppState;
use scene::{Pace, STRIDE, Scene, Setup};

/// The scenes the app ships, adapted from claude-desktop-themes (MIT, see
/// `themes/scenes/LICENSE`) plus the app's own.
const SCENES: &[(&str, &str)] = &[
    ("aurora", include_str!("../../../themes/scenes/aurora.js")),
    ("petals", include_str!("../../../themes/scenes/petals.js")),
    (
        "rosefall",
        include_str!("../../../themes/scenes/rosefall.js"),
    ),
    (
        "heavy-rain-forest",
        include_str!("../../../themes/scenes/heavy-rain-forest.js"),
    ),
    (
        "tube-amp",
        include_str!("../../../themes/scenes/tube-amp.js"),
    ),
    (
        "context-rain",
        include_str!("../../../themes/scenes/context-rain.js"),
    ),
    (
        "egdev-pulso",
        include_str!("../../../themes/scenes/egdev-pulso.js"),
    ),
    ("panda", include_str!("../../../themes/scenes/panda.js")),
    (
        "gentle-panda",
        include_str!("../../../themes/scenes/gentle-panda.js"),
    ),
    (
        "cloud-drift",
        include_str!("../../../themes/scenes/cloud-drift.js"),
    ),
    (
        "fireflies",
        include_str!("../../../themes/scenes/fireflies.js"),
    ),
    (
        "honu-lagoon",
        include_str!("../../../themes/scenes/honu-lagoon.js"),
    ),
    (
        "jellyfish",
        include_str!("../../../themes/scenes/jellyfish.js"),
    ),
    (
        "koi-pond",
        include_str!("../../../themes/scenes/koi-pond.js"),
    ),
    (
        "lantern-night",
        include_str!("../../../themes/scenes/lantern-night.js"),
    ),
    ("moonlit", include_str!("../../../themes/scenes/moonlit.js")),
    (
        "neon-rain",
        include_str!("../../../themes/scenes/neon-rain.js"),
    ),
    (
        "sakura-dusk",
        include_str!("../../../themes/scenes/sakura-dusk.js"),
    ),
    (
        "snow-cabin",
        include_str!("../../../themes/scenes/snow-cabin.js"),
    ),
    (
        "star-voyage",
        include_str!("../../../themes/scenes/star-voyage.js"),
    ),
];

/// A built-in scene's code by name.
pub fn builtin_scene(name: &str) -> Option<&'static str> {
    SCENES
        .iter()
        .find(|(n, _)| *n == name)
        .map(|(_, code)| *code)
}

/// The names of the built-in scenes.
pub fn builtin_scene_names() -> impl Iterator<Item = &'static str> {
    SCENES.iter().map(|(name, _)| *name)
}

/// Pictures the shipped example themes name in `image`: the embedded copies
/// have no folder to find them in. Credits in
/// `crates/core/themes/examples/IMAGES.md`.
const IMAGES: &[(&str, &[u8])] = &[(
    "gentle-panda-yozakura.jpg",
    include_bytes!("../../../../core/themes/examples/gentle-panda-yozakura.jpg"),
)];

/// A built-in picture's bytes by file name.
pub fn builtin_image(name: &str) -> Option<&'static [u8]> {
    IMAGES
        .iter()
        .find(|(n, _)| *n == name)
        .map(|(_, bytes)| *bytes)
}

/// What of a theme failed or drew: its JavaScript, or what the GPU shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Part {
    Scene,
    Stage,
}

/// The last scene that failed: `(theme, which part, why)`.
static SCENE_ERROR: std::sync::Mutex<Option<(String, Part, String)>> = std::sync::Mutex::new(None);

/// Where a failing scene's error is written, so the agent that wrote the
/// scene can read why it doesn't show.
pub fn error_file() -> Option<std::path::PathBuf> {
    crate::shared::themes::app_themes_dir().map(|dir| dir.join("scene-error.txt"))
}

/// A `part` of `theme` failed (`Some`) or drew (`None`), which says nothing
/// of the other one.
fn report(theme: &str, part: Part, error: Option<String>) {
    let mut last = SCENE_ERROR.lock().unwrap();
    match error {
        Some(error) => {
            if let Some(path) = error_file() {
                let _ = std::fs::write(
                    path,
                    format!("Theme \"{theme}\": the scene stopped.\n{error}\n"),
                );
            }
            *last = Some((theme.to_string(), part, error));
        }
        None if last
            .as_ref()
            .is_some_and(|(t, p, _)| t == theme && *p == part) =>
        {
            *last = None;
            if let Some(path) = error_file() {
                let _ = std::fs::remove_file(path);
            }
        }
        None => {}
    }
}

/// Write what is wrong in the layers of `theme` where the agent that wrote
/// them looks ([`error_file`]); nothing wrong removes what was said of them.
fn note_layers(theme: &str, notes: &[String]) {
    let Some(path) = error_file() else {
        return;
    };
    let title = format!("Theme \"{theme}\": in its layers,\n");
    if !notes.is_empty() {
        let _ = std::fs::write(path, format!("{title}{}\n", notes.join("\n")));
    } else if std::fs::read_to_string(&path).is_ok_and(|said| said.starts_with(&title)) {
        let _ = std::fs::remove_file(path);
    }
}

/// Why the scene of the theme called `theme` stopped, if it did.
pub fn scene_error(theme: &str) -> Option<String> {
    SCENE_ERROR
        .lock()
        .unwrap()
        .as_ref()
        .filter(|(t, _, _)| t == theme)
        .map(|(_, _, e)| e.clone())
}

/// The scene running for this window, and what it was started from; the
/// latest frame's effect patches as images (dropped from GPUI's atlas when
/// the next frame replaces them); and the video playing.
#[derive(Default)]
struct Slot {
    running: Option<Running>,
    patches: Option<(usize, Vec<Arc<RenderImage>>)>,
    stage: Option<Staged>,
    /// The stage's picture last painted, where the window paints it.
    layers: Option<Arc<RenderImage>>,
    blurred: Option<Blurred>,
    video: Option<Playing>,
    held: Option<Held>,
    /// A held frame is being drawn: one at a time, however many come (a
    /// window being resized gets one per size).
    drawing: bool,
}

impl Slot {
    /// Free the pictures as large as the window when the backdrop leaves it.
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.on_release_in(window, |slot, window, _| {
            let held = slot.held.take().and_then(|held| held.image());
            for image in slot.layers.take().into_iter().chain(held) {
                let _ = window.drop_image(image);
            }
        })
        .detach();
        Self::default()
    }
}

/// The frame a scene holds still on, with what the window paints around it.
struct Held {
    frame: Arc<scene::Frame>,
    around: Around,
    /// Both in one picture, once drawn; the inner `None`: they can't be.
    drawn: Option<Option<Arc<Drawn>>>,
}

impl Held {
    fn image(self) -> Option<Arc<RenderImage>> {
        Some(self.drawn??.picture.clone())
    }
}

/// A held frame's picture, and the commands that go over it.
struct Drawn {
    picture: Arc<RenderImage>,
    rest: Vec<f64>,
}

/// What the window paints right under and over a scene's frame, and the
/// pixels a logical one spans.
#[derive(Clone, PartialEq)]
struct Around {
    /// Empty when something else is between the sky and the scene.
    sky: Vec<u32>,
    bg: u32,
    fade: f32,
    veil: f32,
    scale: f32,
}

impl Around {
    /// The fade and the veil over a scene in a window of `size`, as commands.
    fn over(&self, size: (f32, f32)) -> Vec<f64> {
        let mut commands = Vec::new();
        if self.fade > 0. {
            let (w, h) = (f64::from(size.0), f64::from(size.1));
            let (bg, fade) = (f64::from(self.bg), f64::from(self.fade));
            commands.extend([1., 0., 0., w, h, 0., bg, fade, 0., 0.]);
        }
        if self.veil > 0. {
            commands.extend(veil_commands(self.bg, self.veil, size));
        }
        commands
    }

    /// `frame` with these around it, in one picture.
    fn draw(&self, frame: &scene::Frame) -> Option<Drawn> {
        let mut commands = sky_commands(&self.sky, frame.size);
        commands.extend_from_slice(&frame.commands);
        commands.extend(self.over(frame.size));
        let still = still::draw(&commands, &frame.points, frame.size, self.scale)?;
        Some(Drawn {
            picture: Arc::new(still.picture),
            rest: still.rest,
        })
    }
}

/// The picture of `frame`, which a scene holds still on (`None`: it moves,
/// or there is none), once it is ready; until then the window paints the
/// frame itself. It is drawn when the window paints the same frame a second
/// time, on a background thread, and waits for a redraw to be shown: a
/// window at rest isn't redrawn for it. A picture no longer shown leaves
/// GPUI's atlas.
fn held_still(
    frame: Option<&Arc<scene::Frame>>,
    around: &Around,
    slot: &Entity<Slot>,
    window: &mut Window,
    cx: &mut App,
) -> Option<Arc<Drawn>> {
    let (drawn, stale) = slot.update(cx, |slot, cx| {
        if let (Some(held), Some(frame)) = (&slot.held, frame)
            && Arc::ptr_eq(&held.frame, frame)
            && held.around == *around
        {
            if let Some(drawn) = &held.drawn {
                return (drawn.clone(), None);
            }
            if !slot.drawing {
                slot.drawing = true;
                let (frame, around) = (frame.clone(), around.clone());
                let drawing = cx.background_executor().spawn(async move {
                    let drawn = around.draw(&frame).map(Arc::new);
                    (frame, around, drawn)
                });
                cx.spawn(async move |slot, cx| {
                    let (frame, around, drawn) = drawing.await;
                    let _ = slot.update(cx, |slot, _| {
                        slot.drawing = false;
                        if let Some(held) = slot.held.as_mut()
                            && Arc::ptr_eq(&held.frame, &frame)
                            && held.around == around
                        {
                            held.drawn = Some(drawn);
                        }
                    });
                })
                .detach();
            }
            return (None, None);
        }
        let next = frame.map(|frame| Held {
            frame: frame.clone(),
            around: around.clone(),
            drawn: None,
        });
        let stale = std::mem::replace(&mut slot.held, next);
        (None, stale.and_then(Held::image))
    });
    if let Some(stale) = stale {
        let _ = window.drop_image(stale);
    }
    drawn
}

/// The backdrop's video in this window, and the task that redraws the
/// window as its frames come.
struct Playing {
    path: PathBuf,
    options: PlayOptions,
    player: Result<VideoPlayer, VideoError>,
    playing: bool,
    /// The newest frame's pixels made an image (where frames are pixels),
    /// dropped from GPUI's atlas when the next frame replaces it.
    image: Option<(Arc<Vec<u8>>, Arc<RenderImage>)>,
    _redraw: Option<Task<()>>,
}

impl Playing {
    /// Open `source` paused; each frame it decodes redraws the window.
    fn open(source: &VideoSource, options: PlayOptions, cx: &mut Context<Slot>) -> Self {
        let player = VideoPlayer::open(&source.path, options);
        let redraw = player.as_ref().ok().map(|player| {
            let ready = player.ready();
            cx.spawn(async move |slot, cx| {
                while ready.recv().await.is_ok() {
                    crate::shared::diagnostics::frame_at(std::panic::Location::caller());
                    if slot.update(cx, |_, cx| cx.notify()).is_err() {
                        break;
                    }
                }
            })
        });
        Self {
            path: source.path.clone(),
            options,
            player,
            playing: false,
            image: None,
            _redraw: redraw,
        }
    }
}

/// The video that couldn't play, and why.
struct VideoTrouble(Option<(PathBuf, VideoError)>);

impl Global for VideoTrouble {}

/// Why the backdrop's video can't play, if it can't: its picture (if it
/// has one) shows instead.
pub fn video_error(cx: &App) -> Option<VideoError> {
    let (path, error) = cx.try_global::<VideoTrouble>()?.0.as_ref()?;
    let video = custom::effective(cx)?.video.as_ref()?;
    (video.path == *path).then(|| error.clone())
}

/// Note whether the video at `path` plays, for [`video_error`]; the windows
/// redraw (Configuration shows it) when that changes.
fn note_video(path: &std::path::Path, error: Option<VideoError>, cx: &mut App) {
    let now = cx.try_global::<VideoTrouble>().and_then(|t| t.0.as_ref());
    let changed = match (&error, now) {
        (Some(error), now) => now != Some(&(path.to_path_buf(), error.clone())),
        (None, Some((failed, _))) => failed == path,
        (None, None) => false,
    };
    if changed {
        cx.set_global(VideoTrouble(error.map(|e| (path.to_path_buf(), e))));
        cx.defer(|cx| cx.refresh_windows());
    }
}

/// A scene, the code and settings it was started from, and the task that
/// redraws the window as its frames come.
struct Running {
    code: Arc<str>,
    key: String,
    scene: Scene,
    _redraw: Task<()>,
}

/// What the GPU draws for this window, what it was started from, and the
/// task that redraws the window when it has something for it.
struct Staged {
    theme: String,
    /// It hides whatever is behind it.
    covers: bool,
    layers: Option<Arc<LayerSource>>,
    key: String,
    /// The one it takes over from, on view until this one has something to
    /// show: a change of the Blur slider would blink otherwise.
    before: Option<Box<Staged>>,
    runner: Runner,
    /// Where its frames go without the window being drawn.
    underlay: Option<Underlay>,
    _redraw: Task<()>,
}

/// The theme's picture blurred at the Blur slider's strength: made on a
/// background thread once per picture and strength, and dropped from
/// GPUI's atlas when either changes.
struct Blurred {
    /// The picture's id and the strength in whole percent.
    key: (u64, u32),
    /// `None` while it is being made; the sharp picture shows meanwhile.
    image: Option<Arc<RenderImage>>,
    _making: Task<()>,
}

/// How much a theme's scene moves, the person's choice in Configuration ›
/// Theme, saved as `backdropMotion` in the app's settings file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Motion {
    /// Up to 60 fps, in step with the display.
    Fluid,
    /// Up to 20 fps, and the default.
    #[default]
    Smooth,
    /// Up to 12 fps, not tweened: the least work while moving.
    Calm,
    /// One still frame: no work while it shows.
    Still,
}

impl Motion {
    const KEY: &str = "backdropMotion";
    pub const ALL: [Motion; 4] = [Motion::Fluid, Motion::Smooth, Motion::Calm, Motion::Still];

    /// What the choice is called, as the catalog key of its label.
    pub fn label_key(self) -> &'static str {
        match self {
            Motion::Fluid => "settings.appearance.theme.motion_fluid",
            Motion::Smooth => "settings.appearance.theme.motion_smooth",
            Motion::Calm => "settings.appearance.theme.motion_calm",
            Motion::Still => "settings.appearance.theme.motion_still",
        }
    }

    /// One line for Configuration, next to the choice: what it does, as the
    /// catalog key of its summary.
    pub fn summary_key(self) -> &'static str {
        match self {
            Motion::Fluid => "settings.appearance.theme.motion_summary_fluid",
            Motion::Smooth => "settings.appearance.theme.motion_summary_smooth",
            Motion::Calm => "settings.appearance.theme.motion_summary_calm",
            Motion::Still => "settings.appearance.theme.motion_summary_still",
        }
    }

    /// What the settings file calls it (it was already saved before the
    /// interface had a language, so the value stays the same).
    fn id(self) -> &'static str {
        match self {
            Motion::Fluid => "fluid",
            Motion::Smooth => "smooth",
            Motion::Calm => "calm",
            Motion::Still => "still",
        }
    }

    /// Its name in a diagnostics recording (`features::diagnostics`), which
    /// maintainers read: not interface text, so it is not translated. The row
    /// draws [`Motion::label_key`].
    pub fn label(self) -> &'static str {
        match self {
            Motion::Fluid => "Fluid",
            Motion::Smooth => "Smooth",
            Motion::Calm => "Calm",
            Motion::Still => "Still",
        }
    }

    /// How often a moving scene may draw, keeping the whole app at about 10%
    /// of one core with a scene moving (each window redraw costs 2–3.5 ms
    /// there on a 3440 × 1440 window). Fluid lets the script take half a
    /// core, so a frame of up to about 8 ms keeps 60 fps; Smooth and Calm
    /// keep it under 4% (a frame of 2 ms keeps Smooth's 20 fps).
    fn pace(self) -> Pace {
        let (fps, share) = match self {
            Motion::Fluid => (60., 0.5),
            Motion::Smooth => (20., 0.04),
            Motion::Calm | Motion::Still => (12., 0.04),
        };
        Pace {
            period: Duration::from_secs_f64(1. / fps),
            share,
        }
    }

    /// For a scene whose frames follow one another, how often the window
    /// draws, moving the shapes between frames itself ([`scene::tween`]),
    /// and the slower pace the scene computes them at: 8 a second within 3%
    /// at Smooth, 15 within 8% at Fluid. Calm draws only the scene's
    /// frames.
    fn tween(self, active: bool, code: Option<&str>) -> Option<(Duration, Pace)> {
        // Rain cells appear and disappear, and forest rain sheets wrap.
        // A chance match doesn't identify the same drops. Keep foreground
        // rain at the motion's direct pace instead of switching to keyframes.
        if active
            && code.is_some_and(|code| {
                ["context-rain", "heavy-rain-forest"]
                    .into_iter()
                    .any(|name| builtin_scene(name) == Some(code))
            })
        {
            return None;
        }
        let (every, fps, share) = match self {
            Motion::Fluid => (60., 15., 0.08),
            Motion::Smooth => (20., 8., 0.03),
            Motion::Calm | Motion::Still => return None,
        };
        Some((
            Duration::from_secs_f64(1. / every),
            Pace {
                period: Duration::from_secs_f64(1. / fps),
                share,
            },
        ))
    }
}

struct MotionChoice(Motion);

impl Global for MotionChoice {}

struct DecorationsChoice(ThemeDecorations);

impl Global for DecorationsChoice {}

/// The machine's power state, polled every [`POWER_POLL`].
struct PowerNow(Power);

impl Global for PowerNow {}

/// How often the power state is read again.
const POWER_POLL: Duration = Duration::from_secs(20);

/// Whether motion keeps running while the window is in the background, the
/// person's choice in Configuration › Appearance, saved as
/// `animateWhenUnfocused` (`true` or `false`) in the app's settings file.
/// Missing means off: motion rests while the window is behind.
const UNFOCUSED_KEY: &str = "animateWhenUnfocused";

struct UnfocusedChoice(bool);

impl Global for UnfocusedChoice {}

/// The saved [`UNFOCUSED_KEY`]: off unless it is `true`.
fn read_animate_unfocused(path: &std::path::Path) -> bool {
    crate::shared::themes::read_key(path, UNFOCUSED_KEY)
        .and_then(|value| value.as_bool())
        .unwrap_or(false)
}

/// Whether scenes keep moving while the person works (types, or the shown
/// agent answers), the person's choice in Configuration › Appearance, saved
/// as `animateWhileWorking` (`true` or `false`) in the app's settings file.
/// Missing means on: themes are there to move. Off, scenes hold still while
/// the person works, as wallpaper apps pause while another app is in use.
const WORKING_KEY: &str = "animateWhileWorking";

struct WorkingChoice(bool);

impl Global for WorkingChoice {}

/// The saved [`WORKING_KEY`]: on unless it is `false`.
fn read_animate_while_working(path: &std::path::Path) -> bool {
    crate::shared::themes::read_key(path, WORKING_KEY)
        .and_then(|value| value.as_bool())
        .unwrap_or(true)
}

/// Read the saved motion, decorations, background motion and custom
/// background choices, and keep following the power state.
pub fn init(cx: &mut App) {
    let store = crate::shared::themes::store_path();
    let saved = store
        .as_ref()
        .and_then(|path| crate::shared::themes::read_key(path, Motion::KEY))
        .and_then(|value| {
            let name = value.as_str()?.to_string();
            Motion::ALL
                .into_iter()
                .find(|m| m.id().eq_ignore_ascii_case(&name))
        })
        .unwrap_or_default();
    cx.set_global(MotionChoice(saved));
    let decorations = store
        .as_ref()
        .and_then(|path| crate::shared::themes::read_key(path, theme_decorations::KEY));
    cx.set_global(DecorationsChoice(ThemeDecorations::from_json(
        decorations.as_ref(),
    )));
    cx.set_global(UnfocusedChoice(
        store.as_deref().is_some_and(read_animate_unfocused),
    ));
    cx.set_global(WorkingChoice(
        store.as_deref().is_none_or(read_animate_while_working),
    ));
    custom::init(cx);
    cx.set_global(PowerNow(power::current()));
    cx.spawn(async move |cx| {
        loop {
            cx.background_executor().timer(POWER_POLL).await;
            crate::shared::diagnostics::tick();
            let now = cx
                .background_executor()
                .spawn(async { power::current() })
                .await;
            cx.update(|cx| {
                if cx.global::<PowerNow>().0 != now {
                    cx.set_global(PowerNow(now));
                    cx.refresh_windows();
                }
            });
        }
    })
    .detach();
}

/// How much scenes move by the person's choice.
pub fn motion(cx: &App) -> Motion {
    cx.try_global::<MotionChoice>()
        .map_or_else(Motion::default, |m| m.0)
}

/// How much scenes move now: the person's choice, eased by the power state.
/// On battery Fluid and Smooth slow to Calm; saving power (Low Power Mode,
/// battery saver) holds every scene still.
pub fn motion_now(cx: &App) -> Motion {
    let power = cx
        .try_global::<PowerNow>()
        .map_or_else(Power::default, |p| p.0);
    eased(motion(cx), power)
}

fn eased(motion: Motion, power: Power) -> Motion {
    match (motion, power) {
        (_, Power::Saving) => Motion::Still,
        (Motion::Fluid | Motion::Smooth, Power::Battery) => Motion::Calm,
        (motion, _) => motion,
    }
}

/// Why scenes move less than chosen right now, if they do, as the catalog key
/// of the note.
pub fn power_note_key(cx: &App) -> Option<&'static str> {
    let power = cx
        .try_global::<PowerNow>()
        .map_or_else(Power::default, |p| p.0);
    (motion_now(cx) != motion(cx)).then_some(match power {
        Power::Saving => "settings.appearance.theme.motion_note_saving",
        _ => "settings.appearance.theme.motion_note_battery",
    })
}

/// Choose and save how much scenes move.
pub fn set_motion(motion: Motion, cx: &mut App) {
    cx.set_global(MotionChoice(motion));
    cx.refresh_windows();
    if let Some(path) = crate::shared::themes::store_path() {
        cx.background_executor()
            .spawn(async move {
                let value = serde_json::Value::String(motion.id().to_string());
                let _ = crate::shared::themes::write_key(&path, Motion::KEY, value);
            })
            .detach();
    }
}

/// Whether motion keeps running while the window is in the background, by
/// the person's choice.
pub fn animate_unfocused(cx: &App) -> bool {
    cx.try_global::<UnfocusedChoice>().is_some_and(|c| c.0)
}

/// Choose and save whether motion keeps running while the window is in the
/// background.
pub fn set_animate_unfocused(on: bool, cx: &mut App) {
    cx.set_global(UnfocusedChoice(on));
    cx.refresh_windows();
    if let Some(path) = crate::shared::themes::store_path() {
        cx.background_executor()
            .spawn(async move {
                let _ = crate::shared::themes::write_key(&path, UNFOCUSED_KEY, on.into());
            })
            .detach();
    }
}

/// Whether scenes keep moving while the person works, by their choice.
pub fn animate_while_working(cx: &App) -> bool {
    cx.try_global::<WorkingChoice>().is_none_or(|c| c.0)
}

/// Choose and save whether scenes keep moving while the person works.
pub fn set_animate_while_working(on: bool, cx: &mut App) {
    cx.set_global(WorkingChoice(on));
    cx.refresh_windows();
    if let Some(path) = crate::shared::themes::store_path() {
        cx.background_executor()
            .spawn(async move {
                let _ = crate::shared::themes::write_key(&path, WORKING_KEY, on.into());
            })
            .detach();
    }
}

/// Whether a window lets looping motion run: it is in front, or the person
/// chose to keep motion going behind it.
pub fn lets_move(window_active: bool, animate_unfocused: bool) -> bool {
    window_active || animate_unfocused
}

/// [`lets_move`] for `window` now.
pub fn window_lets_move(window: &Window, cx: &App) -> bool {
    lets_move(window.is_window_active(), animate_unfocused(cx))
}

/// Whether a scene moves: motion isn't Still, the theme gives it a speed and
/// the system doesn't ask for reduced motion; then a window in front moves
/// until it rests for want of input ([`IDLE`]), and a window behind only
/// when the person keeps motion running there ([`animate_unfocused`]),
/// where no input ever comes.
fn scene_moves(
    motion: Motion,
    speed: f32,
    idle: bool,
    window_active: bool,
    animate_unfocused: bool,
    reduce: bool,
) -> bool {
    let window_lets_it = if window_active {
        !idle
    } else {
        animate_unfocused
    };
    motion != Motion::Still && speed > 0. && window_lets_it && !reduce
}

/// Whether themes draw their decorations, by the person's choice.
pub fn decorations(cx: &App) -> ThemeDecorations {
    cx.try_global::<DecorationsChoice>()
        .map_or_else(ThemeDecorations::default, |d| d.0)
}

/// Choose and save whether themes draw their decorations. Hiding them
/// stops the scene: the next frame no longer renders the layer that keeps it.
pub fn set_decorations(choice: ThemeDecorations, cx: &mut App) {
    cx.set_global(DecorationsChoice(choice));
    cx.refresh_windows();
    if let Some(path) = crate::shared::themes::store_path() {
        cx.background_executor()
            .spawn(async move {
                let _ = crate::shared::themes::write_key(
                    &path,
                    theme_decorations::KEY,
                    choice.to_json(),
                );
            })
            .detach();
    }
}

/// The backdrop as it draws now: the active theme's with the person's
/// custom background over it ([`custom`]); `None` when there is nothing to
/// draw or the decorations are hidden.
pub fn shown(cx: &App) -> Option<&Backdrop> {
    decorations(cx)
        .shown()
        .then(|| custom::effective(cx))
        .flatten()
}

/// How long without the person touching the window before a moving scene
/// rests: nobody is watching it, and every frame redraws the window.
const IDLE: Duration = Duration::from_secs(120);

/// How long after the last key, or the end of the shown agent's work, a
/// scene holding still for work moves again.
const QUIET: Duration = Duration::from_secs(5);

/// Whether a scene holds still for work now (the shown agent is working,
/// or the last key or the agent's work ended less than [`QUIET`] ago), and
/// when it may move again: `None` while the agent works, which redraws the
/// window when it stops.
fn work_rest(working: bool, last_work: Option<Instant>, now: Instant) -> (bool, Option<Instant>) {
    if working {
        return (true, None);
    }
    match last_work.map(|at| at + QUIET) {
        Some(until) if until > now => (true, Some(until)),
        _ => (false, None),
    }
}

/// Redraw the view at `at`, keeping a pending redraw in `slot` that is
/// still on its way: when it fires too early, the redraw schedules the next.
fn redraw_at<V: 'static>(slot: &mut Option<(Instant, Task<()>)>, at: Instant, cx: &mut Context<V>) {
    if slot
        .as_ref()
        .is_some_and(|(when, _)| *when > Instant::now())
    {
        return;
    }
    let task = cx.spawn(async move |this, cx| {
        cx.background_executor()
            .timer(at.saturating_duration_since(Instant::now()))
            .await;
        let _ = this.update(cx, |_, cx| cx.notify());
    });
    *slot = Some((at, task));
}

/// Longest step of the parallax drift's easing between two frames: after
/// a rest, the first frame eases from where it was instead of jumping.
const DRIFT_STEP: f32 = 1. / 30.;

/// The window's content drawn over the theme's backdrop. The backdrop's
/// keyed state belongs to this small view, so a moving scene's frames
/// redraw it and the window root only: the content (the workspace) is
/// reused from its cache unless it changed itself. A scene holds still
/// after [`IDLE`] without a key, click, scroll or pointer move in the
/// window, and moves again with the next one; unless the person chose
/// otherwise ([`animate_while_working`]), it also holds still while they
/// type or the shown agent works (`working`), until [`QUIET`] after. The
/// scene reads the shown conversation (`g.app`) from `app`. With parallax,
/// the picture or video drifts against the pointer, eased; the shell
/// redraws only while it drifts.
pub struct Shell {
    /// Between the theme's background and the content.
    rose: Entity<Rose>,
    content: AnyView,
    app: Box<dyn Fn(&App) -> AppState>,
    working: Box<dyn Fn(&App) -> bool>,
    last_input: Instant,
    /// The last key, or the last time the shown agent was seen working.
    last_work: Option<Instant>,
    /// The scene rests for want of input.
    idle: bool,
    /// When the pending idle check fires, and the task that fires it.
    check: Option<(Instant, Task<()>)>,
    /// When the scene resting for work may move again, and its redraw.
    quiet: Option<(Instant, Task<()>)>,
    /// The backdrop drifts with the pointer: pointer moves redraw.
    drifts: bool,
    /// Where the pointer was last seen in the window.
    pointer: Option<Point<Pixels>>,
    /// The same for the GPU's thread, which reads it as it draws.
    followed: Pointer,
    /// How far the picture has drifted, and when that was worked out.
    drift: (f32, f32),
    drift_at: Instant,
}

impl Shell {
    pub fn new(
        content: impl Into<AnyView>,
        app: impl Fn(&App) -> AppState + 'static,
        working: impl Fn(&App) -> bool + 'static,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            rose: cx.new(Rose::new),
            content: content.into(),
            app: Box::new(app),
            working: Box::new(working),
            last_input: Instant::now(),
            last_work: None,
            idle: false,
            check: None,
            quiet: None,
            drifts: false,
            pointer: None,
            followed: Pointer::default(),
            drift: (0., 0.),
            drift_at: Instant::now(),
        }
    }

    #[cfg(test)]
    pub fn rose(&self) -> &Entity<Rose> {
        &self.rose
    }

    fn touched(&mut self, cx: &mut Context<Self>) {
        self.last_input = Instant::now();
        if self.idle {
            self.idle = false;
            cx.notify();
        }
    }

    /// How far the picture drifts this frame with `parallax`: eased toward
    /// where the pointer puts it, asking for the next frame until it
    /// settles. Without parallax it rests in place.
    fn drift_now(&mut self, parallax: f32, window: &mut Window) -> (f32, f32) {
        let now = Instant::now();
        let step = now
            .duration_since(self.drift_at)
            .as_secs_f32()
            .min(DRIFT_STEP);
        self.drift_at = now;
        if parallax <= 0. {
            self.drift = (0., 0.);
            return self.drift;
        }
        let viewport = window.viewport_size();
        let target = self.pointer.map_or((0., 0.), |pointer| {
            parallax_offset(
                (f32::from(pointer.x), f32::from(pointer.y)),
                (f32::from(viewport.width), f32::from(viewport.height)),
                parallax,
            )
        });
        let (drift, settled) = ease_offset(self.drift, target, step);
        self.drift = drift;
        if !settled {
            ui::request_animation_frame(window);
        }
        drift
    }
}

impl Render for Shell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::shared::diagnostics::render("Backdrop");
        self.idle = self.last_input.elapsed() >= IDLE;
        let now = Instant::now();
        let keep_moving = animate_while_working(cx);
        let working = !keep_moving && (self.working)(cx);
        if working {
            self.last_work = Some(now);
        }
        let (resting, wake) = if keep_moving {
            (false, None)
        } else {
            work_rest(working, self.last_work, now)
        };
        let app = (self.app)(cx);
        let parallax = if cx.reduce_motion() {
            0.
        } else {
            shown(cx).map_or(0., |b| b.parallax)
        };
        self.drifts = parallax > 0.;
        let drift = self.drift_now(parallax, window);
        let layer = layer(self.idle, resting, app, drift, &self.followed, window, cx);
        if !self.idle && layer.as_ref().is_some_and(|l| l.moves) {
            redraw_at(&mut self.check, self.last_input + IDLE, cx);
        }
        if let Some(at) = wake.filter(|_| layer.is_some()) {
            redraw_at(&mut self.quiet, at, cx);
        }
        div()
            .relative()
            .size_full()
            .capture_key_down(cx.listener(|this, _: &KeyDownEvent, _, cx| {
                this.last_work = Some(Instant::now());
                this.touched(cx);
            }))
            .capture_any_mouse_down(cx.listener(|this, _: &MouseDownEvent, _, cx| this.touched(cx)))
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, window, cx| {
                this.touched(cx);
                this.pointer = Some(event.position);
                let viewport = window.viewport_size();
                let from_middle = |at: Pixels, side: Pixels| (at / side * 2. - 1.).clamp(-1., 1.);
                *this.followed.lock().unwrap() = (
                    from_middle(event.position.x, viewport.width),
                    from_middle(event.position.y, viewport.height),
                );
                if this.drifts {
                    cx.notify();
                }
            }))
            .on_scroll(cx.listener(|this, _: &ScrollEvent, _, cx| this.touched(cx)))
            .children(layer.map(|l| l.element))
            // Cached: a scene's frames don't paint a still rose again.
            .child(
                AnyView::from(self.rose.clone())
                    .cached(StyleRefinement::default().absolute().inset_0()),
            )
            .child(content(&self.content, window, cx))
    }
}

/// The workspace inside the shell: cached, so a scene's frames don't render
/// it again.
///
/// Except while a screen reader is connected: GPUI builds the accessibility
/// tree again each frame, and a cached view's reused frame adds none of its
/// nodes or actions (`Window::reuse_prepaint` in GPUI). Notified while this
/// frame is drawn, the workspace renders again in the next one, whenever
/// that comes: it asks for no frame. It stays a cached view because one that
/// renders again also renders those cached under it (the panes, the files
/// sidebar), which would otherwise be left out as well.
///
/// On Windows the workspace renders with every frame. Windows asks the app
/// which window control (minimize, maximize, close, title-bar drag) is under
/// the pointer, and GPUI answers from the control areas painted in the last
/// frame; a cached view's reused paint leaves those areas out
/// (`Window::reuse_paint` in GPUI), so while a scene moves the title bar's
/// buttons stop answering (#543). Cache it here too once GPUI replays them.
fn content(content: &AnyView, window: &Window, cx: &mut App) -> AnyElement {
    let accessible = window.is_a11y_active();
    if accessible {
        cx.notify(content.entity_id());
    }
    if cfg!(windows) && !accessible {
        return content.clone().into_any_element();
    }
    content
        .clone()
        .cached(StyleRefinement::default().size_full())
        .into_any_element()
}

/// The backdrop layer, and whether its scene or video moves.
struct Layer {
    element: AnyElement,
    moves: bool,
}

/// What the media canvas draws this frame, and its size in pixels.
enum Media {
    /// A picture (or a video frame made one), at a frame of it.
    Image(Arc<RenderImage>, usize),
    /// A video frame the system decoded, drawn without a copy.
    #[cfg(target_os = "macos")]
    Surface(objc2_core_foundation::CFRetained<objc2_core_video::CVPixelBuffer>),
}

/// Where the picture or video goes: how it fits, where it anchors, its
/// parallax share and how far it has drifted.
#[derive(Clone, Copy)]
struct Placement {
    fit: Fit,
    position: (f32, f32),
    parallax: f32,
    drift: (f32, f32),
}

/// The backdrop layer for the window, or `None` when the active theme has
/// none or its decorations are hidden. Without the layer its keyed state
/// leaves with the frame, and the scene thread and video with it. `idle`:
/// nobody has touched the window for a while, so the scene and video hold
/// still. `working`: the person types or the shown agent works, so they
/// hold still too, also behind the window. `app`: the shown conversation,
/// which the scene reads without restarting. `drift`: how far the picture
/// has drifted with the pointer; `pointer`: where that is, as it moves.
fn layer(
    idle: bool,
    working: bool,
    app: AppState,
    drift: (f32, f32),
    pointer: &Pointer,
    window: &mut Window,
    cx: &mut App,
) -> Option<Layer> {
    let backdrop = shown(cx)?.clone();
    let theme = cx.global::<Themes>().active_theme().clone();
    let motion = motion_now(cx);
    let active = window.is_window_active();
    let unfocused = animate_unfocused(cx);
    let reduce = cx.reduce_motion();
    let moves = |speed| !working && scene_moves(motion, speed, idle, active, unfocused, reduce);
    let moving = moves(backdrop.speed);
    let tween = motion
        .tween(active, backdrop.scene.as_ref().map(|s| s.code.as_ref()))
        .filter(|_| moving);
    let tween_every = tween.map(|(every, _)| every);
    // A GIF plays whenever motion may run, whatever the scene's speed.
    let lively = moves(1.);
    let power = cx
        .try_global::<PowerNow>()
        .map_or_else(Power::default, |p| p.0);
    // Only a custom video can ask to rest on battery.
    let battery_rest =
        power == Power::Battery && custom::custom(cx).is_some_and(|c| c.pause_on_battery);
    let video_moves = backdrop.video.as_ref().is_some_and(|v| moves(v.speed)) && !battery_rest;

    // Kept while the layer renders, so the scene stops with the window or the theme.
    let slot = window.use_keyed_state("theme-backdrop", cx, Slot::new);
    let video_on = play(backdrop.video.as_ref(), video_moves, &slot, window, cx);
    // A playing video replaces the picture: it is only its poster then,
    // shown sharp until the first frame.
    let picture = backdrop.image.clone();
    let blur = cx.global::<Themes>().glass.blur;
    // A scene is redrawn every frame: it is faded toward the background
    // instead of blurred (no CPU blur per frame).
    let fade = if backdrop.scene.is_some() || backdrop.layers.is_some() {
        gentle_core::glass::scene_fade(blur)
    } else {
        0.
    };
    // A camera or effects move the picture on the scene's clock, so they run
    // a scene that draws nothing when the theme has none.
    let picture_moves = !video_on && backdrop.picture_moves();
    let centered =
        backdrop.fit == Fit::Cover && backdrop.position == (0.5, 0.5) && backdrop.parallax == 0.;
    // The GPU draws the layers and what moves the picture's own pixels; the
    // picture goes to it blurred as the slider says, so a new strength
    // starts it again.
    let placed = !video_on && (picture_moves || centered);
    let covers = !video_on && backdrop.layers_cover(backdrop.image_size.is_some() && placed);
    let percent = if picture.is_some() {
        gentle_core::glass::blur_percent(blur)
    } else {
        0
    };
    // With no scene over it, it also does what the window would paint last.
    let whole = covers && backdrop.scene.is_none();
    let look = if whole {
        gpu::Look {
            veil: backdrop.veil,
            fade,
        }
    } else {
        gpu::Look::default()
    };
    // Under a scene, which the window is drawn for anyway, what flows and
    // sways slowly needs fewer frames.
    let mut pace = motion.pace();
    if backdrop.scene.is_some() {
        pace.period = pace.period.mul_f64(UNDER_SCENE);
    }
    let viewport = window.viewport_size();
    let wish = Wish {
        size: (f32::from(viewport.width), f32::from(viewport.height)),
        moving,
        pace,
        look,
        app,
    };
    let stage = backdrop
        .stage(&theme, covers, percent as f32 / 100.)
        .map(|setup| (setup, format!("{percent}|{}", backdrop.speed)));
    let stage = staged(
        stage,
        &theme.name,
        &backdrop,
        wish,
        pointer,
        &slot,
        window,
        cx,
    );
    let on_gpu = covers && stage.is_some();
    let whole = whole && on_gpu;
    let gpu_shows = on_gpu && stage.as_ref().is_some_and(|s| s.status == Status::Showing);
    let blurred = blurred_picture(
        picture.as_ref().filter(|_| !video_on && !on_gpu),
        blur,
        &slot,
        window,
        cx,
    );
    // Effects on the CPU start from the same blurred picture.
    let picture_moves = picture_moves && !on_gpu;
    let effects_blur = if picture_moves && !backdrop.effects.is_empty() {
        percent
    } else {
        0
    };
    let code = backdrop
        .scene
        .as_ref()
        .map(|s| s.code.clone())
        .or_else(|| picture_moves.then(|| STILL.clone()));
    // With a scene running, a picture it can place (covering the window,
    // centered, still or moved by the camera) is painted where each frame
    // puts it, so what the scene draws on it stays on it.
    let camera = backdrop.camera.filter(|_| backdrop.picture_moves());
    let natural = backdrop.image_size.filter(|_| {
        picture.is_some()
            && !video_on
            && code.is_some()
            && (camera.is_some() || centered || picture_moves)
    });
    let clock = stage.as_ref().filter(|_| on_gpu).map(|s| s.clock.clone());
    let scene = code.as_ref().map(|code| {
        // Another stage has another clock: a scene left with the old one
        // would stop.
        let key = format!(
            "{}|{}|{}|{:?}|{:?}|{:?}|{effects_blur}|{:?}",
            model::scene_colors(&theme),
            backdrop.cell,
            backdrop.speed,
            natural,
            camera,
            backdrop
                .effects
                .iter()
                .filter(|_| picture_moves)
                .collect::<Vec<_>>(),
            clock.as_ref().map(Arc::as_ptr)
        );
        slot.update(cx, |slot, cx| {
            // Same scene code keeps the running one: by pointer (built-in
            // themes share one Arc) or by content, so re-parsing the user's
            // themes (any file in the folder changed) doesn't restart an
            // untouched scene from time 0. When only the content matches,
            // the running scene adopts the fresh Arc, so the next frame
            // compares by pointer instead of the whole text again, until
            // the next re-parse.
            let same = slot
                .running
                .as_ref()
                .is_some_and(|r| (Arc::ptr_eq(&r.code, code) || *r.code == **code) && r.key == key);
            if same && let Some(r) = slot.running.as_mut() {
                r.code = code.clone();
            }
            if !same {
                let scene = Scene::start(
                    Setup {
                        theme: theme.name.clone(),
                        code: code.clone(),
                        cell: backdrop.cell,
                        speed: backdrop.speed,
                        colors: model::scene_colors(&theme),
                        image: natural.map(|size| (size, camera)),
                        effects: picture
                            .clone()
                            .filter(|_| picture_moves && !backdrop.effects.is_empty())
                            .map(|image| (image, backdrop.effects.clone())),
                        blur: effects_blur as f32 / 100.,
                        clock,
                    },
                    motion.pace(),
                );
                // The scene says when each frame is ready: the window
                // redraws then, held to the scene's pace, so frames land on
                // the display's refreshes instead of beating against a timer.
                let ready = scene.ready();
                let redraw = cx.spawn(async move |slot, cx| {
                    while let Some(hold) = ready.next().await {
                        if !hold.is_zero() {
                            cx.background_executor().timer(hold).await;
                        }
                        crate::shared::diagnostics::frame_at(std::panic::Location::caller());
                        if slot.update(cx, |_, cx| cx.notify()).is_err() {
                            break;
                        }
                    }
                });
                slot.running = Some(Running {
                    code: code.clone(),
                    key,
                    scene,
                    _redraw: redraw,
                });
            }
            let scene = &slot.running.as_ref().unwrap().scene;
            scene.set_moving(moving);
            scene.set_app(app);
            scene.set_pace(motion.pace());
            scene.set_tween(tween.map(|(_, pace)| pace));
            let latest = scene.frame();
            (latest, tween_every.and_then(|_| scene.tweened()))
        })
    });
    if code.is_none() {
        slot.update(cx, |slot, _| slot.running = None);
    }
    // While the scene's frames follow one another the window moves the
    // shapes between them itself, at the motion's display rate and a little
    // behind the scene, so motion keeps an even speed; the scene needn't
    // ask for draws of its own then.
    let frame = match scene {
        Some((_, Some((from, to)))) => {
            if let Some(every) = tween_every {
                ui::request_frame_in(every, window, cx);
            }
            match to {
                Some((to, along)) => Some(Arc::new(scene::tween(&from, &to, along))),
                None => Some(from),
            }
        }
        Some((frame, None)) => frame,
        None => None,
    };
    let sky = backdrop.sky.clone();
    let dim = backdrop.dim;
    let veil = backdrop.veil;
    let bg = theme.bg;
    let size_slot = slot.clone();
    let patch_slot = slot.clone();
    let video_slot = slot.clone();
    let framed_image = picture.clone().filter(|_| natural.is_some() && !on_gpu);
    // Otherwise the picture (or the video's poster) is placed by its fit.
    let poster = picture.filter(|_| natural.is_none() && !on_gpu);
    let poster_size = backdrop.image_size;
    let poster_blurred = blurred.clone();
    let placement = Placement {
        fit: backdrop.fit,
        position: backdrop.position,
        parallax: backdrop.parallax,
        drift,
    };

    // What the GPU shows covers the sky, or lies under the window's contents.
    let mut sky = if gpu_shows { Vec::new() } else { sky };
    // Right under the scene, the sky is painted with it.
    let under_scene = frame.is_some()
        && poster.is_none()
        && framed_image.is_none()
        && !video_on
        && stage.as_ref().is_none_or(|s| s.image.is_none());
    let around = Around {
        sky: if under_scene {
            std::mem::take(&mut sky)
        } else {
            Vec::new()
        },
        bg,
        fade,
        veil,
        scale: window.scale_factor(),
    };
    let still = held_still(
        frame
            .as_ref()
            .filter(|frame| !moving && !frame.commands.is_empty()),
        &around,
        &slot,
        window,
        cx,
    );

    let mut layer = div().absolute().inset_0();
    if !sky.is_empty() {
        layer = layer.child(
            canvas(
                |_, _, _| {},
                move |bounds, _, window, _| {
                    let size = (f32::from(bounds.size.width), f32::from(bounds.size.height));
                    paint_frame(&sky_commands(&sky, size), &[], bounds, window);
                },
            )
            .absolute()
            .inset_0(),
        );
    }
    if poster.is_some() || video_on {
        layer = layer.child(
            canvas(
                move |_, window, cx| {
                    if video_on && let Some(media) = video_media(&video_slot, window, cx) {
                        return Some(media);
                    }
                    let sharp = poster?.use_render_image(window, cx)?;
                    let image = poster_blurred.unwrap_or(sharp);
                    let (index, next) = gif_frame(&image);
                    if let Some(next) = next.filter(|_| lively) {
                        ui::request_frame_in(next, window, cx);
                    }
                    let size = poster_size.unwrap_or_else(|| {
                        let size = image.size(index);
                        (size.width.0 as f32, size.height.0 as f32)
                    });
                    Some((Media::Image(image, index), size))
                },
                move |bounds, media, window, _| {
                    if let Some((media, size)) = media {
                        paint_media(&media, size, placement, bounds, window);
                        if dim > 0. {
                            window.paint_quad(fill(bounds, color(f64::from(bg), f64::from(dim))));
                        }
                    }
                },
            )
            .absolute()
            .inset_0(),
        );
    }
    if let Some(image) = stage.as_ref().and_then(|s| s.image.clone()) {
        let slot = slot.clone();
        layer = layer.child(
            canvas(
                |_, _, _| {},
                move |bounds, _, window, cx| paint_stage(image, bounds, &slot, window, cx),
            )
            .absolute()
            .inset_0(),
        );
    }
    if code.is_some() || (stage.is_some() && !whole) {
        layer = layer.child(
            canvas(
                move |bounds, window, cx| {
                    // A new size wakes the scene, which redraws the window
                    // once its frame for that size is ready.
                    if let Some(running) = &size_slot.read(cx).running {
                        let size = (f32::from(bounds.size.width), f32::from(bounds.size.height));
                        running.scene.set_size(size.0, size.1);
                    }
                    let sharp = framed_image?.use_render_image(window, cx)?;
                    let image = blurred.unwrap_or(sharp);
                    let (index, next) = gif_frame(&image);
                    if let Some(next) = next.filter(|_| moving) {
                        ui::request_frame_in(next, window, cx);
                    }
                    Some((image, index))
                },
                move |bounds, image, window, cx| {
                    let size = (f32::from(bounds.size.width), f32::from(bounds.size.height));
                    if let Some((image, index)) = image {
                        let [x, y, w, h] = frame
                            .as_ref()
                            .filter(|f| f.size == size)
                            .and_then(|f| f.image)
                            .or_else(|| natural.map(|n| model::image_rect(size, n, None, 0.)))
                            .unwrap_or([0., 0., size.0, size.1]);
                        let at = Bounds::new(
                            point(bounds.origin.x + px(x), bounds.origin.y + px(y)),
                            gpui_kit::size(px(w), px(h)),
                        );
                        let _ =
                            window.paint_image(bounds, at, Corners::default(), image, index, false);
                        if let Some(frame) = frame.as_ref().filter(|f| f.size == size) {
                            paint_patches(frame, at, bounds, &patch_slot, window, cx);
                        }
                        if dim > 0. {
                            window.paint_quad(fill(bounds, color(f64::from(bg), f64::from(dim))));
                        }
                    }
                    if let Some(frame) = frame.as_ref().filter(|f| f.size == size)
                        && let Some(Drawn { picture, rest }) = still.as_deref()
                        && window
                            .paint_image(
                                bounds,
                                bounds,
                                Corners::default(),
                                picture.clone(),
                                0,
                                false,
                            )
                            .is_ok()
                    {
                        paint_frame(rest, &frame.points, bounds, window);
                        return;
                    }
                    // In layers ([`paint_frame`]): thousands of overlapping
                    // shapes share a few draw orders instead of each being
                    // placed in GPUI's bounds tree, by far the costliest
                    // part otherwise.
                    paint_frame(&sky_commands(&around.sky, size), &[], bounds, window);
                    if let Some(frame) = &frame {
                        paint_frame(&frame.commands, &frame.points, bounds, window);
                    }
                    paint_frame(&around.over(size), &[], bounds, window);
                },
            )
            .absolute()
            .inset_0(),
        );
    }
    Some(Layer {
        element: layer.into_any_element(),
        moves: moving || video_moves,
    })
}

/// What the window needs of its stage this time.
struct StageView {
    status: Status,
    clock: Arc<runner::Clock>,
    /// The picture to paint, where frames don't go to the screen by
    /// themselves.
    image: Option<Arc<RenderImage>>,
}

/// Keep the window's stage running from `setup` (with what else it depends
/// on, as text), showing `wish`; start it again when what it draws changed,
/// and end it without one. `None` when there is none, or this machine can't
/// draw it: the window then draws what it can by itself.
#[allow(clippy::too_many_arguments)]
fn staged(
    setup: Option<(gpu::StageSetup, String)>,
    theme: &str,
    backdrop: &Backdrop,
    wish: Wish,
    pointer: &Pointer,
    slot: &Entity<Slot>,
    window: &mut Window,
    cx: &mut App,
) -> Option<StageView> {
    let Some((setup, more)) = setup else {
        let stale = slot.update(cx, |slot, _| {
            slot.stage = None;
            slot.layers.take()
        });
        if let Some(stale) = stale {
            let _ = window.drop_image(stale);
        }
        return None;
    };
    let picture = setup.picture.as_ref().filter(|_| setup.covers);
    let key = format!(
        "{more}|{}|{:?}|{:?}|{}|{:?}|{:?}|{:?}",
        setup.covers,
        setup.sky,
        setup.tones,
        setup.dim,
        setup.effects,
        backdrop.camera,
        picture.map(|(image, _)| image.id()),
    );
    // Themes read again (any file in the folder changed) don't restart one
    // whose own files are the same.
    let same = slot.read(cx).stage.as_ref().is_some_and(|s| {
        s.key == key
            && match (&s.layers, &backdrop.layers) {
                (Some(a), Some(b)) => Arc::ptr_eq(a, b) || a == b,
                (a, b) => a.is_none() && b.is_none(),
            }
    });
    if !same {
        let covers = setup.covers;
        // Of several in a row, the last that showed.
        let before = slot
            .update(cx, |slot, _| slot.stage.take())
            .and_then(|mut old| match old.runner.status() {
                Status::Showing => Some(Box::new(old)),
                _ => old.before.take(),
            })
            .filter(|old| covers && old.covers);
        let over = before.as_ref().and_then(|old| old.underlay.as_ref());
        let underlay = covers.then(|| Underlay::new(window, over)).flatten();
        let runner = Runner::start(
            RunnerSetup {
                theme: theme.to_string(),
                layer: underlay.as_ref().map(Underlay::layer),
                picture: picture
                    .and(backdrop.image_size)
                    .map(|size| (size, backdrop.camera)),
                speed: backdrop.speed,
                pointer: pointer.clone(),
                clock: before
                    .as_ref()
                    .filter(|old| old.theme == theme)
                    .map(|old| old.runner.clock()),
                stage: setup,
            },
            wish,
        );
        slot.update(cx, |slot, cx| {
            let ready = runner.ready();
            let redraw = cx.spawn(async move |slot, cx| {
                while ready.recv().await.is_ok() {
                    // A moving scene draws the window at its own rate and
                    // takes the picture along: a draw for each would be twice
                    // as many. This is for when it doesn't.
                    let waits = |slot: &Slot| {
                        let stage = slot.stage.as_ref();
                        slot.running.is_some() && stage.is_some_and(|s| s.runner.waiting())
                    };
                    if slot.read_with(cx, |slot, _| waits(slot)).unwrap_or(false) {
                        cx.background_executor().timer(SCENE_TAKES).await;
                        if !slot.read_with(cx, |slot, _| waits(slot)).unwrap_or(false) {
                            continue;
                        }
                    }
                    crate::shared::diagnostics::frame_at(std::panic::Location::caller());
                    if slot.update(cx, |_, cx| cx.notify()).is_err() {
                        break;
                    }
                }
            });
            slot.stage = Some(Staged {
                theme: theme.to_string(),
                covers,
                layers: backdrop.layers.clone(),
                key,
                before,
                runner,
                underlay,
                _redraw: redraw,
            });
        });
    }
    slot.update(cx, |slot, _| {
        let stage = slot.stage.as_mut()?;
        stage.layers = backdrop.layers.clone();
        let status = stage.runner.status();
        stage.runner.wish(wish);
        if status != Status::Starting {
            stage.before = None;
        }
        if status == Status::Failed {
            stage.underlay = None;
            return None;
        }
        if let Some(before) = &stage.before {
            before.runner.wish(wish);
            return Some(StageView {
                status: before.runner.status(),
                clock: stage.runner.clock(),
                image: before.runner.image(),
            });
        }
        Some(StageView {
            status,
            clock: stage.runner.clock(),
            image: stage.runner.image(),
        })
    })
}

/// How much longer the stage's frames last with a scene over them: 12 a
/// second at Smooth instead of 20.
const UNDER_SCENE: f64 = 5. / 3.;

/// How long a new picture of the stage waits for the scene's own redraw.
const SCENE_TAKES: Duration = Duration::from_millis(60);

/// Open, keep or close the window's video for `source`, and play or pause
/// it. A new file opens a new player; new options reach the one playing.
/// Whether a video plays (opened).
fn play(
    source: Option<&VideoSource>,
    playing: bool,
    slot: &Entity<Slot>,
    window: &mut Window,
    cx: &mut App,
) -> bool {
    let Some(source) = source else {
        let stale = slot.update(cx, |slot, _| slot.video.take().and_then(|v| v.image));
        if let Some((_, image)) = stale {
            let _ = window.drop_image(image);
        }
        return false;
    };
    let options = PlayOptions {
        speed: source.speed,
        looping: source.looping,
    };
    let (stale, error) = slot.update(cx, |slot, cx| {
        let mut stale = None;
        if slot.video.as_ref().is_none_or(|v| v.path != source.path) {
            stale = slot.video.take().and_then(|v| v.image);
            slot.video = Some(Playing::open(source, options, cx));
        }
        let Some(video) = slot.video.as_mut() else {
            return (stale, None);
        };
        if let Ok(player) = &video.player {
            if video.options != options {
                player.set_options(options);
                video.options = options;
            }
            if video.playing != playing {
                player.set_playing(playing);
                video.playing = playing;
            }
        }
        (stale, video.player.as_ref().err().cloned())
    });
    if let Some((_, image)) = stale {
        let _ = window.drop_image(image);
    }
    let opened = error.is_none();
    note_video(&source.path, error, cx);
    opened
}

/// The video's newest frame, ready to paint, and its size (the video's
/// own, which a copied frame may be scaled down from); `None` before the
/// first. Pixel frames become an image once each, and the previous one
/// leaves GPUI's atlas.
fn video_media(
    slot: &Entity<Slot>,
    window: &mut Window,
    cx: &mut App,
) -> Option<(Media, (f32, f32))> {
    let (frame, size) = {
        let player = slot.read(cx).video.as_ref()?.player.as_ref().ok()?;
        (player.frame()?, player.size())
    };
    match frame {
        // Placed once the decoder knows the video's size.
        #[cfg(target_os = "macos")]
        VideoFrame::Surface(buffer) => Some((Media::Surface(buffer), size?)),
        VideoFrame::Pixels {
            width,
            height,
            bgra,
        } => {
            let size = size.unwrap_or((width as f32, height as f32));
            let (image, stale) = slot.update(cx, |slot, _| {
                let playing = slot.video.as_mut()?;
                if let Some((held, image)) = &playing.image
                    && Arc::ptr_eq(held, &bgra)
                {
                    return Some((image.clone(), None));
                }
                let buffer = image::RgbaImage::from_raw(width, height, bgra.as_ref().clone())?;
                let image = Arc::new(RenderImage::new(vec![image::Frame::new(buffer)]));
                let stale = playing.image.replace((bgra, image.clone()));
                Some((image, stale.map(|(_, old)| old)))
            })?;
            if let Some(stale) = stale {
                let _ = window.drop_image(stale);
            }
            Some((Media::Image(image, 0), size))
        }
    }
}

/// Paint `media` (`natural` pixels) in `bounds` where `placement` puts it:
/// once, or tiled; never outside `bounds`. Center and Tile show the media
/// at its own pixels (one image pixel per device pixel, so it stays sharp
/// on high-density screens), and every edge lands on a device pixel, so
/// tiles meet without a seam.
fn paint_media(
    media: &Media,
    natural: (f32, f32),
    placement: Placement,
    bounds: Bounds<Pixels>,
    window: &mut Window,
) {
    let scale = window.scale_factor().max(1.);
    let natural = match placement.fit {
        Fit::Center | Fit::Tile => (natural.0 / scale, natural.1 / scale),
        Fit::Cover | Fit::Contain => natural,
    };
    let area = (f32::from(bounds.size.width), f32::from(bounds.size.height));
    let rects = media_rect(
        area,
        natural,
        placement.fit,
        placement.position,
        placement.parallax,
        placement.drift,
    );
    let (ox, oy) = (f32::from(bounds.origin.x), f32::from(bounds.origin.y));
    let snap = |v: f32| (v * scale).round() / scale;
    for [x, y, w, h] in rects {
        let (x0, y0) = (snap(ox + x), snap(oy + y));
        let (x1, y1) = (snap(ox + x + w), snap(oy + y + h));
        let at = Bounds::new(
            point(px(x0), px(y0)),
            gpui_kit::size(px(x1 - x0), px(y1 - y0)),
        );
        match media {
            Media::Image(image, index) => {
                let _ = window.paint_image(
                    bounds,
                    at,
                    Corners::default(),
                    image.clone(),
                    *index,
                    false,
                );
            }
            // A surface stretches to its bounds: the mask crops what
            // overflows the window.
            #[cfg(target_os = "macos")]
            Media::Surface(buffer) => {
                window.with_content_mask(Some(ContentMask { bounds }), |window| {
                    window.paint_surface(at, buffer.clone())
                });
            }
        }
    }
}

/// `picture` blurred at `blur` (0–1), once it is ready; `None` while it is
/// sharp or still being made (the sharp picture shows). The copy is made on
/// a background thread from the frames GPUI already decoded; a copy for
/// another picture or strength leaves the atlas.
fn blurred_picture(
    picture: Option<&Arc<Image>>,
    blur: f32,
    slot: &Entity<Slot>,
    window: &mut Window,
    cx: &mut App,
) -> Option<Arc<RenderImage>> {
    let percent = gentle_core::glass::blur_percent(blur);
    let key = picture
        .filter(|_| percent > 0)
        .map(|image| (image.id(), percent));
    let existing = slot.update(cx, |slot, _| match &slot.blurred {
        Some(blurred) if Some(blurred.key) == key => Ok(blurred.image.clone()),
        _ => Err(slot.blurred.take().and_then(|b| b.image)),
    });
    match existing {
        Ok(image) => return image,
        Err(Some(stale)) => {
            let _ = window.drop_image(stale);
        }
        Err(None) => {}
    }
    let key = key?;
    // GPUI decodes the picture (and caches it); until then, try next frame.
    let sharp = picture.cloned()?.use_render_image(window, cx)?;
    let strength = percent as f32 / 100.;
    let making = cx
        .background_executor()
        .spawn(async move { blur_frames(&sharp, strength) });
    let weak = slot.downgrade();
    let task = window.spawn(cx, async move |cx| {
        let Some(image) = making.await else {
            return;
        };
        let _ = weak.update(cx, |slot, _| {
            if let Some(blurred) = slot.blurred.as_mut().filter(|b| b.key == key) {
                blurred.image = Some(Arc::new(image));
            }
        });
        let _ = cx.update(|window, _| window.refresh());
    });
    slot.update(cx, |slot, _| {
        slot.blurred = Some(Blurred {
            key,
            image: None,
            _making: task,
        })
    });
    None
}

/// Every frame of `sharp` (one for a still, all of a GIF's), blurred.
fn blur_frames(sharp: &RenderImage, blur: f32) -> Option<RenderImage> {
    let frames = (0..sharp.frame_count())
        .map(|i| {
            let size = sharp.size(i);
            let buffer = image::RgbaImage::from_raw(
                size.width.0 as u32,
                size.height.0 as u32,
                sharp.as_bytes(i)?.to_vec(),
            )?;
            // BGRA in, BGRA out: the blur treats every channel alike.
            Some(image::Frame::from_parts(
                soften(buffer, blur),
                0,
                0,
                sharp.delay(i),
            ))
        })
        .collect::<Option<Vec<_>>>()?;
    Some(RenderImage::new(frames))
}

/// `picture` blurred at `blur` (0–1) as `gentle_core::glass::PictureBlur`
/// plans it: shrunk, then blurred; unchanged at 0.
fn soften(picture: image::RgbaImage, blur: f32) -> image::RgbaImage {
    let (width, height) = picture.dimensions();
    let Some(plan) = gentle_core::glass::PictureBlur::new(blur, width, height) else {
        return picture;
    };
    let (w, h) = plan.size(width, height);
    let small = image::imageops::resize(&picture, w, h, image::imageops::FilterType::Triangle);
    image::imageops::fast_blur(&small, plan.sigma)
}

/// An empty scene: it runs the camera and effects over an image when the
/// theme has no scene of its own.
static STILL: LazyLock<Arc<str>> = LazyLock::new(|| Arc::from("SCENES.still = {};"));

/// Paint `frame`'s effect patches over the picture drawn at `picture`. Each
/// frame's patches become images once; the previous frame's are dropped
/// from GPUI's atlas, so a moving effect doesn't fill it.
fn paint_patches(
    frame: &Arc<scene::Frame>,
    picture: Bounds<Pixels>,
    clip: Bounds<Pixels>,
    slot: &Entity<Slot>,
    window: &mut Window,
    cx: &mut App,
) {
    if frame.patches.is_empty() {
        return;
    }
    let key = Arc::as_ptr(frame) as usize;
    let (images, stale) = slot.update(cx, |slot, _| {
        if let Some((at, images)) = &slot.patches
            && *at == key
        {
            return (images.clone(), Vec::new());
        }
        let images: Vec<Arc<RenderImage>> = frame
            .patches
            .iter()
            .filter_map(|patch| {
                let buffer = image::RgbaImage::from_raw(
                    patch.width,
                    patch.height,
                    patch.bgra.as_ref().clone(),
                )?;
                Some(Arc::new(RenderImage::new(vec![image::Frame::new(buffer)])))
            })
            .collect();
        let stale = slot
            .patches
            .replace((key, images.clone()))
            .map(|(_, old)| old)
            .unwrap_or_default();
        (images, stale)
    });
    for old in stale {
        let _ = window.drop_image(old);
    }
    let (x, y) = (f32::from(picture.origin.x), f32::from(picture.origin.y));
    let (w, h) = (
        f32::from(picture.size.width),
        f32::from(picture.size.height),
    );
    for (patch, image) in frame.patches.iter().zip(images) {
        let [u0, v0, u1, v1] = patch.rect;
        let at = Bounds::new(
            point(px(x + u0 * w), px(y + v0 * h)),
            gpui_kit::size(px((u1 - u0) * w), px((v1 - v0) * h)),
        );
        let _ = window.paint_image(clip, at, Corners::default(), image, 0, false);
    }
}

/// Paint the stage's picture over `bounds`; the one painted before it
/// leaves GPUI's atlas.
fn paint_stage(
    image: Arc<RenderImage>,
    bounds: Bounds<Pixels>,
    slot: &Entity<Slot>,
    window: &mut Window,
    cx: &mut App,
) {
    let stale = slot.update(cx, |slot, _| slot.layers.replace(image.clone()));
    if let Some(stale) = stale.filter(|stale| stale.id != image.id) {
        let _ = window.drop_image(stale);
    }
    let _ = window.paint_image(bounds, bounds, Corners::default(), image, 0, false);
}

/// The frame of an animated image (a GIF) to show now, by the wall clock,
/// and how long until the next one; a still image is frame 0, for good.
fn gif_frame(image: &RenderImage) -> (usize, Option<Duration>) {
    let count = image.frame_count();
    if count < 2 {
        return (0, None);
    }
    let delays: Vec<u128> = (0..count)
        .map(|i| Duration::from(image.delay(i)).as_millis().max(20))
        .collect();
    let total: u128 = delays.iter().sum();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis())
        % total;
    let mut start = 0;
    for (i, delay) in delays.iter().enumerate() {
        if now < start + delay {
            let left = (start + delay - now) as u64;
            return (i, Some(Duration::from_millis(left)));
        }
        start += delay;
    }
    (0, None)
}

/// How calm the veil is at `u` (0 left, 1 right): clear at the sides, full
/// in the middle, with smoothstep shoulders. A straight ramp meeting the
/// flat middle shows a crease the eye reads as a line, so each shoulder is
/// many short ramps along a curve whose slope fades to zero at both ends.
fn veil_alpha(veil: f32, u: f32) -> f64 {
    let shoulder = |t: f32| {
        let t = t.clamp(0., 1.);
        t * t * (3. - 2. * t)
    };
    let rise = shoulder((u - 0.1) / 0.26);
    let fall = shoulder((0.9 - u) / 0.26);
    f64::from(veil) * 0.85 * f64::from(rise.min(fall))
}

/// Calm the middle of a window of `w` by `h`, where the conversation is,
/// toward the background, fading in from lively sides: as a scene's commands
/// (`kit.js`).
fn veil_commands(bg: u32, veil: f32, (w, h): (f32, f32)) -> Vec<f64> {
    let mut commands = Vec::new();
    // Translucent bands meet edge to edge on whole pixels: any overlap
    // would draw twice and show as a darker line.
    let edge = |at: f32| f64::from((w * at).round());
    let mut band = |from: f32, to: f32| {
        let (left, right) = (edge(from), edge(to));
        if right <= left {
            return;
        }
        let (width, height, bg) = (right - left, f64::from(h), f64::from(bg));
        let (a, b) = (veil_alpha(veil, from), veil_alpha(veil, to));
        commands.extend(if a == b {
            [1., left, 0., width, height, 0., bg, a, 0., 0.]
        } else {
            [5., left, 0., width, height, 90., bg, bg, a, b]
        });
    };
    const STEPS: usize = 16;
    for (start, end) in [(0.1, 0.36), (0.64, 0.9)] {
        for i in 0..STEPS {
            let from = start + (end - start) * i as f32 / STEPS as f32;
            let to = start + (end - start) * (i + 1) as f32 / STEPS as f32;
            band(from, to);
        }
    }
    band(0.36, 0.64);
    commands
}

fn color(hex: f64, alpha: f64) -> Hsla {
    let c: Hsla = rgb(hex as u32 & 0xffffff).into();
    c.opacity(alpha.clamp(0., 1.) as f32)
}

/// The sky over a window of `w` by `h`: a vertical gradient through its
/// colors, one band per pair, as a scene's commands (`kit.js`).
fn sky_commands(colors: &[u32], (w, h): (f32, f32)) -> Vec<f64> {
    let (w, h) = (f64::from(w), f64::from(h));
    if let [only] = colors {
        return vec![1., 0., 0., w, h, 0., f64::from(*only), 1., 0., 0.];
    }
    let height = h / colors.len().saturating_sub(1).max(1) as f64;
    colors
        .windows(2)
        .enumerate()
        .flat_map(|(i, pair)| {
            let (from, to) = (f64::from(pair[0]), f64::from(pair[1]));
            // A pixel of overlap hides the seams.
            let (top, height) = (height * i as f64, height + 1.);
            [5., 0., top, w, height, 180., from, to, 1., 1.]
        })
        .collect()
}

/// A glyph shaped once: its font, id, advance and vertical metrics.
#[derive(Clone, Copy)]
struct Glyph {
    font: FontId,
    id: GlyphId,
    emoji: bool,
    width: f32,
    ascent: f32,
    descent: f32,
}

thread_local! {
    static GLYPH_CACHE: std::cell::RefCell<HashMap<(char, u32, bool), Option<Glyph>>> =
        Default::default();
    /// The family the cached glyphs were shaped with; a new code font
    /// empties the cache.
    static GLYPH_FAMILY: std::cell::RefCell<SharedString> = Default::default();
}

fn glyph(
    ch: char,
    size: f32,
    bold: bool,
    family: &SharedString,
    window: &mut Window,
) -> Option<Glyph> {
    let key = (ch, (size * 4.).round() as u32, bold);
    if let Some(hit) = GLYPH_CACHE.with(|c| c.borrow().get(&key).copied()) {
        return hit;
    }
    let mut text = [0u8; 4];
    let text = ch.encode_utf8(&mut text);
    let mut font = font(family.clone());
    if bold {
        font.weight = FontWeight::BOLD;
    }
    let run = TextRun {
        len: text.len(),
        font,
        color: black(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let layout = window
        .text_system()
        .layout_line(text, px(size), &[run], None);
    let shaped = layout.runs.first().and_then(|run| {
        let g = run.glyphs.first()?;
        Some(Glyph {
            font: run.font_id,
            id: g.id,
            emoji: g.is_emoji,
            width: f32::from(layout.width),
            ascent: f32::from(layout.ascent),
            descent: f32::from(layout.descent),
        })
    });
    GLYPH_CACHE.with(|c| {
        let mut cache = c.borrow_mut();
        // Scenes draw a handful of characters; this only guards a runaway one.
        if cache.len() > 4096 {
            cache.clear();
        }
        cache.insert(key, shaped);
    });
    shaped
}

/// Side of a glow's picture, in pixels: scaled to any radius, the falloff
/// stays smooth.
const GLOW_SIZE: u32 = 64;
/// Steps of a glow's alpha: each has its own picture, as GPUI can't fade
/// an image; finer than the eye tells apart.
const GLOW_LEVELS: f64 = 64.;

thread_local! {
    /// Glow pictures by color and alpha step, kept in GPUI's atlas.
    static GLOW_CACHE: std::cell::RefCell<HashMap<(u32, u8), Arc<RenderImage>>> =
        Default::default();
}

/// The picture of a glow of `rgb` at `alpha`, or `None` when it's too faint
/// to show. One image replaces the 28 stacked discs it used to be.
fn glow_image(rgb: u32, alpha: f64, window: &mut Window) -> Option<Arc<RenderImage>> {
    let level = (alpha.clamp(0., 1.) * GLOW_LEVELS).round() as u8;
    if level == 0 {
        return None;
    }
    GLOW_CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        if let Some(hit) = cache.get(&(rgb, level)) {
            return Some(hit.clone());
        }
        // Only guards a scene that animates its glows' colors.
        if cache.len() >= 512 {
            for (_, old) in cache.drain() {
                let _ = window.drop_image(old);
            }
        }
        let image = Arc::new(glow_picture(rgb, f64::from(level) / GLOW_LEVELS)?);
        cache.insert((rgb, level), image.clone());
        Some(image)
    })
}

/// A glow's falloff as straight-alpha BGRA pixels: what the 28 discs
/// stacked, each `alpha` × 0.085 and a 28th smaller than the last, came to
/// at each distance, without their steps. Its last pixel is clear all around
/// ([`glow_picture_bounds`]).
fn glow_picture(rgb: u32, alpha: f64) -> Option<RenderImage> {
    const RINGS: f64 = 28.;
    let each = alpha * 0.085;
    let half = f64::from(GLOW_SIZE) / 2.;
    let radius = half - 1.;
    let [_, r, g, b] = rgb.to_be_bytes();
    let mut bgra = Vec::with_capacity((GLOW_SIZE * GLOW_SIZE * 4) as usize);
    for y in 0..GLOW_SIZE {
        for x in 0..GLOW_SIZE {
            let d = (f64::from(x) + 0.5 - half).hypot(f64::from(y) + 0.5 - half) / radius;
            // How many discs cover this distance.
            let discs = if d <= 1. {
                (RINGS * (1. - d) + 1.).min(RINGS)
            } else {
                0.
            };
            let a = 1. - (1. - each).powf(discs);
            bgra.extend([b, g, r, (a * 255.).round() as u8]);
        }
    }
    let buffer = image::RgbaImage::from_raw(GLOW_SIZE, GLOW_SIZE, bgra)?;
    Some(RenderImage::new(vec![image::Frame::new(buffer)]))
}

/// Where a glow's whole picture goes for its `disc` to be drawn from inside
/// the picture's last pixel: GPUI packs the pictures with no room between
/// them, so a strip of its neighbour shows in the edge of one scaled up.
fn glow_picture_bounds(disc: Bounds<Pixels>) -> Bounds<Pixels> {
    disc.dilate(disc.size.width / (GLOW_SIZE - 2) as f32)
}

/// The subpaths of a path command's `count` points from `start` (`kit.js`:
/// each run of x, y pairs ends with a NaN pair, `1` when it closes), or
/// nothing when the command points outside `points`.
fn subpaths(points: &[f64], start: f64, count: f64) -> impl Iterator<Item = (&[[f64; 2]], bool)> {
    let pairs = points.as_chunks::<2>().0;
    let (start, count) = (start as usize, count as usize);
    let run = pairs.get(start..start.saturating_add(count)).unwrap_or(&[]);
    run.split_inclusive(|p| p[0].is_nan())
        .map(|run| match run.split_last() {
            Some((last, body)) if last[0].is_nan() => (body, last[1] != 0.),
            _ => (run, false),
        })
}

/// Where a run of commands from `start` ends that one layer draws in their
/// own order. Within a layer GPUI draws every quad, then every path, then
/// glyphs, then pictures, so a shape of an earlier kind after a later one
/// (a torii's rects after a mountain's path) starts a new layer, or it
/// would draw under what the scene drew before it.
fn run_end(chunks: &[[f64; STRIDE]], start: usize) -> usize {
    let mut top = 0;
    for (i, c) in chunks.iter().enumerate().skip(start) {
        let rank = match c[0] as u32 {
            1 | 2 | 5 => 1,
            6..=8 => 2,
            3 => 3,
            4 => 4,
            _ => 0,
        };
        if rank < top {
            return i;
        }
        top = rank;
    }
    chunks.len()
}

/// Paint a scene's frame (`kit.js` documents the commands) in `bounds`, in
/// the order it drew them: each run [`run_end`] finds in one layer, so
/// thousands of shapes share a few draw orders instead of each being placed
/// in GPUI's bounds tree.
fn paint_frame(commands: &[f64], points: &[f64], bounds: Bounds<Pixels>, window: &mut Window) {
    let family = ui::mono();
    GLYPH_FAMILY.with(|current| {
        if *current.borrow() != family {
            GLYPH_CACHE.with(|c| c.borrow_mut().clear());
            *current.borrow_mut() = family.clone();
        }
    });
    let (ox, oy) = (f32::from(bounds.origin.x), f32::from(bounds.origin.y));
    let at = |x: f64, y: f64| point(px(ox + x as f32), px(oy + y as f32));
    let chunks = commands.as_chunks::<STRIDE>().0;
    let mut start = 0;
    while start < chunks.len() {
        let end = run_end(chunks, start);
        window.paint_layer(|window| paint_run(&chunks[start..end], points, at, &family, window));
        start = end;
    }
}

/// One run of [`paint_frame`], in the layer it is in.
fn paint_run(
    commands: &[[f64; STRIDE]],
    points: &[f64],
    at: impl Fn(f64, f64) -> Point<Pixels>,
    family: &SharedString,
    window: &mut Window,
) {
    for c in commands {
        match c[0] as u32 {
            // rect: x, y, w, h, radius, color, alpha
            1 => {
                if c[7] < 0.005 {
                    continue;
                }
                let bounds = Bounds::new(at(c[1], c[2]), size(px(c[3] as f32), px(c[4] as f32)));
                window.paint_quad(fill(bounds, color(c[6], c[7])).corner_radii(px(c[5] as f32)));
            }
            // ellipse: x, y, rx, ry, color, alpha
            2 => {
                if c[6] < 0.005 {
                    continue;
                }
                let (rx, ry) = (c[3] as f32, c[4] as f32);
                let bounds =
                    Bounds::new(at(c[1] - c[3], c[2] - c[4]), size(px(rx * 2.), px(ry * 2.)));
                window.paint_quad(fill(bounds, color(c[5], c[6])).corner_radii(px(rx.min(ry))));
            }
            // glyph: x (center), y (middle), size, code point, color, alpha, bold
            3 => {
                if c[6] < 0.01 {
                    continue;
                }
                let Some(ch) = char::from_u32(c[4] as u32) else {
                    continue;
                };
                let size = (c[3] as f32).clamp(4., 200.);
                let Some(g) = glyph(ch, size, c[7] != 0., family, window) else {
                    continue;
                };
                let baseline = at(
                    c[1] - f64::from(g.width) / 2.,
                    c[2] + f64::from(g.ascent - g.descent) / 2.,
                );
                let _ = if g.emoji {
                    window.paint_emoji(baseline, g.font, g.id, px(size))
                } else {
                    window.paint_glyph(baseline, g.font, g.id, px(size), color(c[5], c[6]))
                };
            }
            // glow: x, y, r, color, alpha (no radial gradient in GPUI: a
            // picture of the falloff, scaled to the radius)
            4 => {
                let r = c[3];
                let Some(image) = glow_image(c[4] as u32, c[5], window) else {
                    continue;
                };
                let bounds = Bounds::new(
                    at(c[1] - r, c[2] - r),
                    size(px(r as f32 * 2.), px(r as f32 * 2.)),
                );
                let picture = glow_picture_bounds(bounds);
                let _ = window.paint_image(bounds, picture, Corners::default(), image, 0, false);
            }
            // gradient: x, y, w, h, angle, from, to, from alpha, to alpha
            5 => {
                let bounds = Bounds::new(at(c[1], c[2]), size(px(c[3] as f32), px(c[4] as f32)));
                let gradient = linear_gradient(
                    c[5] as f32,
                    linear_color_stop(color(c[6], c[8]), 0.),
                    linear_color_stop(color(c[7], c[9]), 1.),
                );
                window.paint_quad(fill(bounds, gradient));
            }
            // line: x1, y1, x2, y2, width, color, alpha
            6 => {
                let mut path = PathBuilder::stroke(px((c[5] as f32).max(0.5)));
                path.move_to(at(c[1], c[2]));
                path.line_to(at(c[3], c[4]));
                if let Ok(path) = path.build() {
                    window.paint_path(path, color(c[6], c[7]));
                }
            }
            // path: start, count, stroke width (0 fills), color, alpha
            // path gradient: start, count, angle, from, to, from alpha, to alpha
            7 | 8 => {
                let gradient = c[0] as u32 == 8;
                let width = if gradient { 0. } else { c[3] as f32 };
                if !gradient && c[5] < 0.005 {
                    continue;
                }
                let mut path = if width > 0. {
                    PathBuilder::stroke(px(width))
                } else {
                    PathBuilder::fill()
                };
                for (run, closed) in subpaths(points, c[1], c[2]) {
                    let [first, rest @ ..] = run else { continue };
                    if rest.is_empty() {
                        continue;
                    }
                    path.move_to(at(first[0], first[1]));
                    for p in rest {
                        path.line_to(at(p[0], p[1]));
                    }
                    if closed || width == 0. {
                        path.close();
                    }
                }
                let Ok(path) = path.build() else { continue };
                if gradient {
                    window.paint_path(
                        path,
                        linear_gradient(
                            c[3] as f32,
                            linear_color_stop(color(c[4], c[6]), 0.),
                            linear_color_stop(color(c[5], c[7]), 1.),
                        ),
                    );
                } else {
                    window.paint_path(path, color(c[4], c[5]));
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    // Not a glob: GPUI exports a `test` attribute that would shadow `#[test]`.
    use super::{
        AppState, GLOW_SIZE, Motion, MotionChoice, Power, PowerNow, QUIET, STRIDE, Shell,
        UNFOCUSED_KEY, WORKING_KEY, eased, glow_picture, glow_picture_bounds, lets_move,
        read_animate_unfocused, read_animate_while_working, run_end, scene_moves, work_rest,
    };
    use std::time::{Duration, Instant};

    use std::cell::Cell;
    use std::rc::Rc;

    use gpui_kit::{
        AnyView, AppContext as _, Bounds, Context, Empty, Entity, IntoElement, Modifiers,
        MouseButton, ParentElement as _, Render, StyleRefinement, Styled as _, TestAppContext,
        VisualTestContext, Window, WindowBounds, WindowOptions, div, point, px, size,
    };

    use crate::shared::button::ActionButton;
    use crate::shared::{diagnostics, themes};

    /// A view with a button, and maybe another view cached under it, as the
    /// workspace has its panes. Counts its renders and its button's clicks.
    struct Buttons {
        name: &'static str,
        nested: Option<Entity<Buttons>>,
        renders: usize,
        clicks: Rc<Cell<usize>>,
    }

    impl Buttons {
        fn new(name: &'static str, nested: Option<Entity<Buttons>>) -> Self {
            Self {
                name,
                nested,
                renders: 0,
                clicks: Rc::default(),
            }
        }
    }

    impl Render for Buttons {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            self.renders += 1;
            let (name, clicks) = (self.name, self.clicks.clone());
            div()
                .size_full()
                .child(
                    ActionButton::new(name)
                        .label(name)
                        .debug_selector(move || name.into())
                        .on_click(move |_, _, _| clicks.set(clicks.get() + 1)),
                )
                .children(self.nested.clone().map(|nested| {
                    div()
                        .w_full()
                        .h(px(100.))
                        .child(AnyView::from(nested).cached(StyleRefinement::default().size_full()))
                }))
        }
    }

    /// A shell over a workspace with a cached pane, under a theme with no
    /// background: a test draws the scene's frames by notifying the shell.
    struct Shelled<'a> {
        cx: &'a mut VisualTestContext,
        shell: Entity<Shell>,
        workspace: Entity<Buttons>,
        pane: Entity<Buttons>,
    }

    impl<'a> Shelled<'a> {
        fn new(cx: &'a mut TestAppContext) -> Self {
            cx.update(|cx| {
                gpui_kit::init(cx);
                cx.set_global(themes::Themes {
                    catalog: themes::load_catalog(Vec::new(), Vec::new()),
                    active: 0,
                    glass: themes::Glass::DEFAULT,
                    interface_size: gentle_core::interface_size::DEFAULT,
                    fonts: themes::Fonts::default(),
                });
            });
            let pane = cx.new(|_| Buttons::new("pane", None));
            let workspace = cx.new(|_| Buttons::new("workspace", Some(pane.clone())));
            let content = workspace.clone();
            let (shell, cx) = cx.add_window_view(|_, cx| {
                Shell::new(content, |_| AppState::default(), |_| false, cx)
            });
            cx.run_until_parked();
            Self {
                cx,
                shell,
                workspace,
                pane,
            }
        }

        fn scene_frame(&mut self) {
            self.shell.update(self.cx, |_, cx| cx.notify());
            self.cx.run_until_parked();
        }

        /// How many times the workspace and its pane have rendered.
        fn renders(&self) -> (usize, usize) {
            let renders = |view: &Entity<Buttons>| view.read_with(self.cx, |v, _| v.renders);
            (renders(&self.workspace), renders(&self.pane))
        }

        /// The buttons a screen reader can press, by name.
        fn pressable(&mut self) -> Vec<String> {
            let tree: serde_json::Value = self
                .cx
                .update(|window, _| window.debug_a11y_tree_json())
                .and_then(|json| serde_json::from_str(&json).ok())
                .expect("an accessibility tree");
            let mut names: Vec<_> = tree["nodes"]
                .as_object()
                .expect("nodes")
                .values()
                .map(|node| &node["aria"])
                .filter(|aria| {
                    aria["role"] == "Button" && aria["on_action"] == serde_json::json!(["Click"])
                })
                .map(|aria| aria["label"].as_str().unwrap_or_default().to_owned())
                .collect();
            names.sort();
            names
        }

        /// Presses and releases each button with a scene's frame between.
        fn click_across_a_frame(&mut self) {
            for name in ["workspace", "pane"] {
                let at = self.cx.debug_bounds(name).expect(name).center();
                self.cx
                    .simulate_mouse_down(at, MouseButton::Left, Modifiers::default());
                self.scene_frame();
                self.cx
                    .simulate_mouse_up(at, MouseButton::Left, Modifiers::default());
            }
        }

        fn clicks(&self) -> (usize, usize) {
            let clicks = |view: &Entity<Buttons>| view.read_with(self.cx, |v, _| v.clicks.get());
            (clicks(&self.workspace), clicks(&self.pane))
        }
    }

    #[gpui::test]
    fn a_screen_reader_keeps_every_button_on_each_frame_of_a_scene(cx: &mut TestAppContext) {
        let mut shelled = Shelled::new(cx);
        shelled.cx.simulate_accessibility_activation();
        shelled.cx.run_until_parked();
        assert_eq!(shelled.pressable(), ["pane", "workspace"], "on connecting");
        for frame in 1..=3 {
            shelled.scene_frame();
            assert_eq!(shelled.pressable(), ["pane", "workspace"], "frame {frame}");
        }
        // Keeping them asks for no frames of its own.
        let renders = shelled.renders();
        shelled.cx.run_until_parked();
        assert_eq!(shelled.renders(), renders);
        // Nor is a click lost to a frame that renders the button again.
        shelled.click_across_a_frame();
        assert_eq!(shelled.clicks(), (1, 1));
    }

    #[gpui::test]
    fn a_click_across_a_frame_of_a_scene_counts_once(cx: &mut TestAppContext) {
        let mut shelled = Shelled::new(cx);
        shelled.click_across_a_frame();
        assert_eq!(shelled.clicks(), (1, 1));
    }

    #[gpui::test]
    fn without_a_screen_reader_a_scenes_frames_reuse_the_workspace(cx: &mut TestAppContext) {
        let mut shelled = Shelled::new(cx);
        let (workspace, pane) = shelled.renders();
        shelled.scene_frame();
        shelled.scene_frame();
        // Windows always renders the workspace itself (see `content`).
        let again = if cfg!(windows) { 2 } else { 0 };
        assert_eq!(shelled.renders(), (workspace + again, pane));
    }

    /// Redraws `shell` as a caret or a spinner in its window does, until what
    /// the window paints is `what`.
    fn redrawn_until(
        what: &str,
        shell: &Entity<Shell>,
        cx: &mut VisualTestContext,
        done: impl Fn(usize) -> bool,
    ) {
        let since = Instant::now();
        loop {
            shell.update(cx, |_, cx| cx.notify());
            cx.executor().advance_clock(Duration::from_millis(100));
            cx.run_until_parked();
            let quads = cx.update(|window, _| window.painted_quads().len());
            if done(quads) {
                return;
            }
            let waited = since.elapsed();
            assert!(
                waited < Duration::from_secs(30),
                "not {what}: {quads} quads"
            );
            // The scene and its picture are drawn on threads of their own.
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[gpui::test]
    fn a_scene_holding_still_is_one_picture_and_asks_for_no_draws(cx: &mut TestAppContext) {
        if crate::features::workspace::isolate_test_homes(
            "shared::backdrop::tests::a_scene_holding_still_is_one_picture_and_asks_for_no_draws",
        ) {
            return;
        }
        cx.executor().allow_parking();
        cx.update(gpui_kit::init);
        cx.update(themes::init);
        cx.update(|cx| {
            cx.set_global(PowerNow(Power::default()));
            cx.set_global(MotionChoice(Motion::Still));
            let catalog = &cx.global::<themes::Themes>().catalog;
            let aurora = catalog.iter().position(|t| t.name == "Aurora").unwrap();
            themes::select(aurora, cx);
        });
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                point(px(0.), px(0.)),
                size(px(640.), px(400.)),
            ))),
            ..Default::default()
        };
        let opening = cx.update(|cx| {
            gpui_kit::open_window(options, cx, |_, cx| {
                let content = cx.new(|_| Empty);
                cx.new(|cx| Shell::new(content, |_| AppState::default(), |_| false, cx))
            })
        });
        let (window, shell) = cx.foreground_executor().block_test(opening).unwrap();
        let cx = &mut VisualTestContext::from_window(window, cx);
        cx.update(|window, _| window.activate_window());

        // Its thousands of shapes once, then a picture of them.
        redrawn_until("the scene's shapes", &shell, cx, |quads| quads > 1000);
        redrawn_until("a picture of them", &shell, cx, |quads| quads < 100);

        // At rest nothing draws the window, for longer than any beat of it.
        // The scene's thread may still have a last frame on its way: one
        // that keeps drawing never leaves a stretch without any.
        diagnostics::set_enabled(true);
        let mut drew = Vec::new();
        let rests = (0..5).any(|_| {
            for _ in 0..30 {
                cx.executor().advance_clock(Duration::from_millis(100));
                cx.run_until_parked();
                std::thread::sleep(Duration::from_millis(5));
            }
            let [frames, renders, _] = diagnostics::take();
            let quiet = frames.is_empty() && renders.is_empty();
            drew.push((frames, renders));
            quiet
        });
        assert!(rests, "asked for frames, and drew: {drew:?}");

        // Moving again, the window paints the scene's own frames.
        cx.update(|_, cx| cx.set_global(MotionChoice(Motion::Calm)));
        redrawn_until("the scene moving", &shell, cx, |quads| quads > 1000);
        // Held still again on another frame, that one is a picture too.
        cx.update(|_, cx| cx.set_global(MotionChoice(Motion::Still)));
        redrawn_until("still again", &shell, cx, |quads| quads < 100);
    }

    /// What is beside a glow's picture in GPUI's atlas mixes into what is
    /// drawn of its edge.
    #[test]
    fn a_glow_draws_nothing_of_its_pictures_edge() {
        let picture = glow_picture(0xffffff, 1.).unwrap();
        let (pixels, side) = (picture.as_bytes(0).unwrap(), GLOW_SIZE as usize);
        for i in 0..side {
            for (x, y) in [(i, 0), (i, side - 1), (0, i), (side - 1, i)] {
                assert_eq!(pixels[(y * side + x) * 4 + 3], 0, "{x}, {y}");
            }
        }
        let disc = Bounds::new(point(px(-200.), px(100.)), size(px(620.), px(620.)));
        let whole = glow_picture_bounds(disc);
        let pixel = whole.size.width / GLOW_SIZE as f32;
        for side in [
            disc.left() - whole.left(),
            whole.right() - disc.right(),
            disc.top() - whole.top(),
            whole.bottom() - disc.bottom(),
        ] {
            assert!(side >= pixel * 0.99, "{side:?} of {pixel:?}");
        }
    }

    #[test]
    fn a_shape_of_an_earlier_kind_after_a_later_one_starts_a_new_layer() {
        let command = |kind: f64| {
            let mut c = [0.; STRIDE];
            c[0] = kind;
            c
        };
        // rect, path | rect, ellipse, glyph | path: a rect after a path, or
        // a path after a glyph, would draw under it in the same layer.
        let frame = [
            command(1.),
            command(7.),
            command(1.),
            command(2.),
            command(3.),
            command(6.),
        ];
        assert_eq!(run_end(&frame, 0), 2);
        assert_eq!(run_end(&frame, 2), 5);
        assert_eq!(run_end(&frame, 5), 6);
    }

    #[test]
    fn a_window_behind_rests_motion_unless_the_person_keeps_it() {
        // Off (the default): only a window in front lets motion run.
        assert!(lets_move(true, false));
        assert!(!lets_move(false, false));
        // On: a window behind keeps it running too.
        assert!(lets_move(false, true));
        assert!(lets_move(true, true));
    }

    #[test]
    fn a_scene_behind_moves_only_when_chosen_and_nothing_stops_it() {
        // (motion, speed, idle, window_active, animate_unfocused, reduce)
        assert!(!scene_moves(Motion::Calm, 1., false, false, false, false));
        assert!(scene_moves(Motion::Calm, 1., false, false, true, false));
        // Reduced motion, Still, saving power or no speed still win.
        assert!(!scene_moves(Motion::Calm, 1., false, false, true, true));
        assert!(!scene_moves(Motion::Still, 1., false, false, true, false));
        let saving = eased(Motion::Fluid, Power::Saving);
        assert!(!scene_moves(saving, 1., false, false, true, false));
        assert!(!scene_moves(Motion::Calm, 0., false, false, true, false));
    }

    #[test]
    fn a_kept_scene_behind_never_rests_for_want_of_input() {
        // Nobody touches a window behind: kept moving, it doesn't rest.
        assert!(scene_moves(Motion::Calm, 1., true, false, true, false));
        // In front, an untouched window still rests, with or without it.
        assert!(!scene_moves(Motion::Calm, 1., true, true, true, false));
        assert!(!scene_moves(Motion::Calm, 1., true, true, false, false));
        assert!(scene_moves(Motion::Calm, 1., false, true, false, false));
    }

    #[test]
    fn animate_when_unfocused_is_off_until_saved_on() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "gentle-backdrop-unfocused-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");
        // No file, then a file without the key: off.
        assert!(!read_animate_unfocused(&path));
        crate::shared::themes::write_key(&path, "theme", "Gentle".into()).unwrap();
        assert!(!read_animate_unfocused(&path));
        crate::shared::themes::write_key(&path, UNFOCUSED_KEY, true.into()).unwrap();
        assert!(read_animate_unfocused(&path));
        crate::shared::themes::write_key(&path, UNFOCUSED_KEY, false.into()).unwrap();
        assert!(!read_animate_unfocused(&path));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn animate_while_working_is_on_until_saved_off() {
        let dir = std::env::temp_dir().join(format!(
            "gentle-backdrop-working-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");
        // No file, then a file without the key: on.
        assert!(read_animate_while_working(&path));
        crate::shared::themes::write_key(&path, "theme", "Gentle".into()).unwrap();
        assert!(read_animate_while_working(&path));
        crate::shared::themes::write_key(&path, WORKING_KEY, false.into()).unwrap();
        assert!(!read_animate_while_working(&path));
        crate::shared::themes::write_key(&path, WORKING_KEY, true.into()).unwrap();
        assert!(read_animate_while_working(&path));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_scene_holds_still_while_the_person_works_and_moves_again_after() {
        let now = Instant::now();
        // Never worked: it moves.
        assert_eq!(work_rest(false, None, now), (false, None));
        // The agent works: still, until the agent stops (no timer).
        assert_eq!(work_rest(true, Some(now), now), (true, None));
        // A key a second ago: still, moving again `QUIET` after it.
        let key = now - Duration::from_secs(1);
        assert_eq!(work_rest(false, Some(key), now), (true, Some(key + QUIET)));
        // Long enough after: it moves.
        assert_eq!(work_rest(false, Some(key), key + QUIET), (false, None));
    }
}
