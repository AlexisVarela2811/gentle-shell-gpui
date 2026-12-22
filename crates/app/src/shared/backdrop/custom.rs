//! The person's own background: a picture or video chosen in Configuration ›
//! Appearance › Theme that replaces the active theme's, saved as
//! `customBackground` in the app's settings file:
//!
//! ```json
//! "customBackground": {
//!   "path": "/abs/file.(png|jpg|gif|webp|mp4|mov|m4v|webm)",
//!   "fit": "cover", "position": [0.5, 0.5], "dim": 0.2, "parallax": 0,
//!   "videoSpeed": 1, "loop": true, "pauseOnBattery": false, "keepScene": true, "animate": false
//! }
//! ```
//!
//! It goes over any theme: the theme's sky stays under it, and its scene
//! over it while `keepScene` is on; the theme's own picture, its camera and
//! effects make way.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use gentle_core::backdrop_layout::MAX_PARALLAX;
use gpui_kit::{App, Global};
use serde_json::{Value, json};

use super::model::{self, Backdrop, Fit, Picture, VideoSource};
use crate::shared::themes::{self, Themes};

/// The key in the app's settings file.
pub const KEY: &str = "customBackground";

/// The most a custom background is darkened toward the theme's background.
pub const MAX_DIM: f32 = 0.9;

/// A picture or video the person put behind the panes, and how it shows.
#[derive(Debug, Clone, PartialEq)]
pub struct CustomBackground {
    /// The file, anywhere on disk.
    pub path: PathBuf,
    pub fit: Fit,
    /// Where it anchors (or what part stays when cropped), 0 to 1 each.
    pub position: (f32, f32),
    /// How much it is darkened toward the theme's background, 0 to [`MAX_DIM`].
    pub dim: f32,
    /// The share of the window it drifts with the pointer, 0 (still) to
    /// [`MAX_PARALLAX`].
    pub parallax: f32,
    /// A video's playback rate, 0.25 to 2.
    pub video_speed: f32,
    /// A video starts again at its end; otherwise it holds the last frame.
    pub looping: bool,
    /// A video rests while the machine runs on battery. Off by default: a
    /// chosen video is expected to play.
    pub pause_on_battery: bool,
    /// The theme's scene keeps drawing over it.
    pub keep_scene: bool,
    /// What could move in a picture does: its water, leaves, sky and lamps
    /// ([`model::auto_effects`]), under a slow camera. Only where it covers
    /// the window.
    pub animate: bool,
}

impl Default for CustomBackground {
    fn default() -> Self {
        Self {
            path: PathBuf::new(),
            fit: Fit::Cover,
            position: (0.5, 0.5),
            dim: 0.2,
            parallax: 0.,
            video_speed: 1.,
            looping: true,
            pause_on_battery: false,
            keep_scene: true,
            animate: false,
        }
    }
}

impl CustomBackground {
    /// `path` with the default options.
    pub fn for_file(path: PathBuf) -> Self {
        Self {
            path,
            ..Self::default()
        }
    }

    /// Whether the file plays as a video (by its extension).
    pub fn is_video(&self) -> bool {
        crate::platform::video::is_video(&self.path)
    }

    /// Every number in its range.
    fn clamped(self) -> Self {
        let (slowest, fastest) = VideoSource::SPEEDS;
        Self {
            position: (self.position.0.clamp(0., 1.), self.position.1.clamp(0., 1.)),
            dim: self.dim.clamp(0., MAX_DIM),
            parallax: self.parallax.clamp(0., MAX_PARALLAX),
            video_speed: self.video_speed.clamp(slowest, fastest),
            ..self
        }
    }

    /// The saved form; `None` without a file. Missing options take their
    /// defaults, numbers out of range their nearest end.
    pub fn from_json(value: &Value) -> Option<Self> {
        let path = value.get("path")?.as_str()?.trim();
        if path.is_empty() {
            return None;
        }
        let d = Self::default();
        let number = |key: &str, default: f32| {
            value
                .get(key)
                .and_then(Value::as_f64)
                .map_or(default, |n| n as f32)
        };
        let flag =
            |key: &str, default: bool| value.get(key).and_then(Value::as_bool).unwrap_or(default);
        Some(
            Self {
                path: PathBuf::from(path),
                fit: value
                    .get("fit")
                    .and_then(Value::as_str)
                    .and_then(Fit::from_id)
                    .unwrap_or(d.fit),
                position: model::position(value.get("position")),
                dim: number("dim", d.dim),
                parallax: number("parallax", d.parallax),
                video_speed: number("videoSpeed", d.video_speed),
                looping: flag("loop", d.looping),
                pause_on_battery: flag("pauseOnBattery", d.pause_on_battery),
                keep_scene: flag("keepScene", d.keep_scene),
                animate: flag("animate", d.animate),
            }
            .clamped(),
        )
    }

    pub fn to_json(&self) -> Value {
        json!({
            "path": self.path.to_string_lossy(),
            "fit": self.fit.id(),
            "position": [self.position.0, self.position.1],
            "dim": self.dim,
            "parallax": self.parallax,
            "videoSpeed": self.video_speed,
            "loop": self.looping,
            "pauseOnBattery": self.pause_on_battery,
            "keepScene": self.keep_scene,
            "animate": self.animate,
        })
    }
}

/// The person's custom background, and its picture once read (a video has
/// none: it plays from the file).
struct CustomChoice {
    custom: Option<CustomBackground>,
    picture: Option<Picture>,
}

impl Global for CustomChoice {}

/// The backdrop that draws now (before the decorations choice): the active
/// theme's with the custom background over it. Made again when either
/// changes, not every frame.
struct Effective(Option<Backdrop>);

impl Global for Effective {}

/// The custom background, if the person chose one.
pub fn custom(cx: &App) -> Option<&CustomBackground> {
    cx.try_global::<CustomChoice>()?.custom.as_ref()
}

/// The active theme's backdrop with the custom background over it.
pub(super) fn effective(cx: &App) -> Option<&Backdrop> {
    match cx.try_global::<Effective>() {
        Some(effective) => effective.0.as_ref(),
        // Before `init`: the theme's own.
        None => cx.global::<Themes>().active_theme().background.as_ref(),
    }
}

/// Read the saved custom background (its picture too) and keep the
/// effective backdrop following the theme.
pub(super) fn init(cx: &mut App) {
    let custom = themes::store_path()
        .and_then(|path| themes::read_key(&path, KEY))
        .and_then(|value| CustomBackground::from_json(&value));
    let picture = custom
        .as_ref()
        .filter(|c| !c.is_video())
        .and_then(|c| model::picture_at(&c.path));
    let observing = cx.has_global::<Effective>();
    cx.set_global(CustomChoice { custom, picture });
    refresh(cx);
    if !observing {
        cx.observe_global::<Themes>(refresh).detach();
    }
}

/// Choose the custom background (`None` goes back to the theme's own) and
/// redraw every window; `persist` saves it to the settings file (sliders
/// save on release, not on every step of a drag). A new file is read in the
/// background; the same file with other options isn't read again.
pub fn set_custom(custom: Option<CustomBackground>, persist: bool, cx: &mut App) {
    let custom = custom.map(CustomBackground::clamped);
    let before = cx.try_global::<CustomChoice>();
    let same_file = before
        .and_then(|b| b.custom.as_ref())
        .zip(custom.as_ref())
        .is_some_and(|(a, b)| a.path == b.path);
    let picture = before.filter(|_| same_file).and_then(|b| b.picture.clone());
    let read = custom
        .as_ref()
        .filter(|c| !same_file && !c.is_video())
        .map(|c| c.path.clone());
    let saved = persist.then(|| {
        custom
            .as_ref()
            .map_or(Value::Null, CustomBackground::to_json)
    });
    cx.set_global(CustomChoice { custom, picture });
    refresh(cx);
    cx.refresh_windows();
    if let Some(path) = read {
        cx.spawn(async move |cx| {
            let reading = path.clone();
            let picture = cx
                .background_executor()
                .spawn(async move { model::picture_at(&reading) })
                .await;
            cx.update(|cx| {
                let Some(choice) = cx.try_global::<CustomChoice>() else {
                    return;
                };
                // Another file was chosen meanwhile: this one is stale.
                if choice.custom.as_ref().is_none_or(|c| c.path != path) {
                    return;
                }
                cx.global_mut::<CustomChoice>().picture = picture;
                refresh(cx);
                cx.refresh_windows();
            });
        })
        .detach();
    }
    if let (Some(value), Some(path)) = (saved, themes::store_path()) {
        cx.background_executor()
            .spawn(async move {
                let _ = themes::write_key(&path, KEY, value);
            })
            .detach();
    }
}

/// Make the effective backdrop again from the theme and the custom choice.
fn refresh(cx: &mut App) {
    let Some(themes) = cx.try_global::<Themes>() else {
        return;
    };
    let choice = cx.try_global::<CustomChoice>();
    let backdrop = over(
        themes.active_theme().background.as_ref(),
        choice.and_then(|c| c.custom.as_ref()),
        choice.and_then(|c| c.picture.as_ref()),
    );
    cx.set_global(Effective(backdrop));
}

/// `theme`'s backdrop with `custom` over it: the custom picture (`picture`,
/// once read) or video replaces the theme's picture and video, with the
/// custom fit, position, dim and parallax; the theme's camera and effects
/// leave with its picture, its sky stays, and its scene and layers stay
/// while `keep_scene` is on, but for the layers the custom background takes
/// the place of (`Layer::ground`). `None` when nothing is left to draw.
fn over(
    theme: Option<&Backdrop>,
    custom: Option<&CustomBackground>,
    picture: Option<&Picture>,
) -> Option<Backdrop> {
    let Some(custom) = custom else {
        return theme.cloned();
    };
    let mut backdrop = theme.cloned().unwrap_or_else(Backdrop::empty);
    let video = custom.is_video();
    let picture = picture.filter(|_| !video);
    backdrop.image = picture.map(|(image, _)| image.clone());
    backdrop.image_size = picture.and_then(|(_, size)| *size);
    backdrop.camera = None;
    backdrop.effects = Vec::new();
    backdrop.video = video.then(|| VideoSource {
        path: custom.path.clone(),
        speed: custom.video_speed,
        looping: custom.looping,
    });
    backdrop.fit = custom.fit;
    backdrop.position = custom.position;
    backdrop.dim = custom.dim;
    backdrop.parallax = custom.parallax;
    if !custom.keep_scene {
        backdrop.scene = None;
        backdrop.layers = None;
    }
    if custom.animate && !video && custom.fit == Fit::Cover {
        backdrop.effects = model::auto_effects();
        // And the air it calls for, under what the theme draws over it.
        let mut layers = backdrop.layers.as_deref().cloned().unwrap_or_default();
        layers.stage.auto = true;
        backdrop.layers = Some(Arc::new(layers));
        // The camera moves it instead of the pointer.
        backdrop.parallax = 0.;
        backdrop.camera = Some(model::Camera {
            zoom: 0.05,
            pan: 0.012,
            period: 110.,
            focus: custom.position,
            at: custom.position,
        });
    }
    backdrop.layers = backdrop.layers.map(|layers| {
        let mut over = (*layers).clone();
        let mut kept = layers.stage.layers.iter().map(|layer| !layer.ground);
        over.art.retain(|_| kept.next().unwrap_or(true));
        over.stage.layers.retain(|layer| !layer.ground);
        Arc::new(over)
    });
    let nothing = backdrop.scene.is_none()
        && backdrop.layers.is_none()
        && backdrop.image.is_none()
        && backdrop.video.is_none()
        && backdrop.sky.is_empty();
    (!nothing).then_some(backdrop)
}

/// Whether `path` is a file the custom background takes: a picture the app
/// reads or a video it plays, by extension.
pub fn is_media(path: &Path) -> bool {
    crate::platform::video::is_video(path)
        || path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| PICTURE_EXTENSIONS.iter().any(|p| p.eq_ignore_ascii_case(e)))
}

/// The picture extensions offered and recognized.
pub const PICTURE_EXTENSIONS: [&str; 5] = ["png", "jpg", "jpeg", "gif", "webp"];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shared::backdrop::model::SceneCode;
    use gpui_kit::Image;

    fn picture() -> Picture {
        (
            Arc::new(Image::from_bytes(gpui_kit::ImageFormat::Png, vec![1, 2, 3])),
            Some((40., 30.)),
        )
    }

    fn theme() -> Backdrop {
        let mut theme = Backdrop::empty();
        theme.scene = Some(SceneCode {
            name: "moonlit".into(),
            code: "SCENES.moonlit = {}".into(),
        });
        theme.image = Some(Arc::new(Image::from_bytes(
            gpui_kit::ImageFormat::Png,
            vec![9],
        )));
        theme.image_size = Some((10., 10.));
        theme.camera = Some(model::Camera {
            zoom: 0.1,
            pan: 0.02,
            period: 60.,
            focus: (0.5, 0.5),
            at: (0.5, 0.5),
        });
        theme.sky = vec![0x102030];
        theme.dim = 0.5;
        theme.veil = 0.3;
        theme.speed = 2.;
        theme.video = Some(VideoSource {
            path: "/themes/loop.mp4".into(),
            speed: 1.,
            looping: true,
        });
        theme
    }

    #[test]
    fn without_a_custom_background_the_theme_draws_as_it_is() {
        let theme = theme();
        assert_eq!(over(Some(&theme), None, None), Some(theme));
        assert_eq!(over(None, None, None), None);
    }

    #[test]
    fn a_custom_picture_replaces_the_theme_picture_and_keeps_its_sky_and_scene() {
        let theme = theme();
        let custom = CustomBackground {
            fit: Fit::Contain,
            position: (0.2, 0.8),
            dim: 0.1,
            parallax: 0.03,
            ..CustomBackground::for_file("/me/photo.png".into())
        };
        let picture = picture();
        let shown = over(Some(&theme), Some(&custom), Some(&picture)).unwrap();
        assert!(Arc::ptr_eq(shown.image.as_ref().unwrap(), &picture.0));
        assert_eq!(shown.image_size, Some((40., 30.)));
        // The theme's camera, effects and video went with its picture.
        assert_eq!(
            (shown.camera, shown.effects.len(), &shown.video),
            (None, 0, &None)
        );
        assert_eq!(
            (shown.fit, shown.position, shown.dim, shown.parallax),
            (Fit::Contain, (0.2, 0.8), 0.1, 0.03)
        );
        // The rest is still the theme's.
        assert_eq!((&shown.sky, shown.veil, shown.speed), (&theme.sky, 0.3, 2.));

        // Without keeping the scene, only the sky and the picture are left.
        let alone = CustomBackground {
            keep_scene: false,
            ..custom
        };
        assert_eq!(
            over(Some(&theme), Some(&alone), Some(&picture))
                .unwrap()
                .scene,
            None
        );
    }

    #[test]
    fn animating_a_picture_moves_what_it_finds_only_where_it_covers() {
        let custom = CustomBackground {
            animate: true,
            position: (0.5, 1.),
            parallax: 0.04,
            ..CustomBackground::for_file("/me/photo.png".into())
        };
        let shown = over(None, Some(&custom), Some(&picture())).unwrap();
        assert!(shown.picture_moves() && shown.effects.iter().all(|e| e.key.is_some()));
        assert_eq!(shown.camera.unwrap().at, (0.5, 1.), "its anchor stays");
        assert_eq!(
            CustomBackground::from_json(&custom.to_json()),
            Some(custom.clone())
        );
        let whole = CustomBackground {
            fit: Fit::Contain,
            ..custom
        };
        let shown = over(None, Some(&whole), Some(&picture())).unwrap();
        assert!(!shown.picture_moves());
    }

    #[test]
    fn a_custom_picture_takes_the_place_of_the_layer_the_others_lie_on() {
        let background = json!({"layers": [
            {"type": "shader", "shader": "nebula"},
            {"type": "particles", "shape": "star"}
        ]});
        let theme = model::parse(&json!({ "background": background }), None, |_| None).unwrap();
        let custom = CustomBackground::for_file("/me/photo.png".into());
        let shown = over(Some(&theme), Some(&custom), Some(&picture())).unwrap();
        let layers = shown.layers.unwrap();
        assert_eq!(layers.stage.layers.len(), 1);
        assert_eq!(layers.stage.layers[0].at, "layers[1]");
        assert_eq!(layers.art, [model::Art::None]);

        let alone = CustomBackground {
            keep_scene: false,
            ..custom
        };
        let shown = over(Some(&theme), Some(&alone), Some(&picture())).unwrap();
        assert_eq!(shown.layers, None);
    }

    #[test]
    fn a_custom_video_plays_instead_of_any_theme_picture() {
        let custom = CustomBackground {
            video_speed: 0.5,
            looping: false,
            ..CustomBackground::for_file("/me/waves.MOV".into())
        };
        assert!(custom.is_video());
        // A picture read for some earlier choice never shows under a video.
        let shown = over(Some(&theme()), Some(&custom), Some(&picture())).unwrap();
        assert_eq!(shown.image, None);
        assert_eq!(
            shown.video,
            Some(VideoSource {
                path: "/me/waves.MOV".into(),
                speed: 0.5,
                looping: false,
            })
        );
    }

    #[test]
    fn a_theme_without_a_backdrop_gets_just_the_custom_media() {
        let custom = CustomBackground::for_file("/me/photo.jpg".into());
        let shown = over(None, Some(&custom), Some(&picture())).unwrap();
        assert!(shown.image.is_some());
        assert_eq!((shown.scene, shown.sky.len()), (None, 0));
        assert_eq!(shown.dim, custom.dim);
        // A picture still being read (or unreadable) leaves nothing to draw.
        assert_eq!(over(None, Some(&custom), None), None);
        // The theme's sky stays meanwhile.
        let mut sky = Backdrop::empty();
        sky.sky = vec![0x000000];
        assert_eq!(over(Some(&sky), Some(&custom), None).unwrap().image, None);
    }

    #[test]
    fn the_saved_form_reads_back_and_keeps_numbers_in_range() {
        let custom = CustomBackground {
            fit: Fit::Tile,
            position: (0., 1.),
            dim: 0.4,
            parallax: 0.05,
            video_speed: 1.5,
            looping: false,
            pause_on_battery: false,
            keep_scene: false,
            ..CustomBackground::for_file("/me/waves.webm".into())
        };
        assert_eq!(CustomBackground::from_json(&custom.to_json()), Some(custom));

        // Only a path: every option takes its default.
        let plain = CustomBackground::from_json(&json!({"path": "/me/a.png"})).unwrap();
        assert_eq!(plain, CustomBackground::for_file("/me/a.png".into()));

        let wild = CustomBackground::from_json(&json!({
            "path": "/me/a.png", "fit": "stretch", "position": [3, -1],
            "dim": 5, "parallax": 1, "videoSpeed": 0
        }))
        .unwrap();
        assert_eq!(
            (
                wild.fit,
                wild.position,
                wild.dim,
                wild.parallax,
                wild.video_speed
            ),
            (Fit::Cover, (1., 0.), MAX_DIM, MAX_PARALLAX, 0.25)
        );

        // No file, no custom background (`null` is how removing it is saved).
        for value in [json!(null), json!({}), json!({"path": "  "})] {
            assert_eq!(CustomBackground::from_json(&value), None, "{value}");
        }
    }

    #[test]
    fn media_files_by_extension() {
        for name in [
            "a.PNG", "b.jpeg", "c.gif", "d.webp", "e.mp4", "f.MOV", "g.webm",
        ] {
            assert!(is_media(Path::new(name)), "{name}");
        }
        for name in ["a.txt", "b", "c.json", "d.gentletheme"] {
            assert!(!is_media(Path::new(name)), "{name}");
        }
    }
}
