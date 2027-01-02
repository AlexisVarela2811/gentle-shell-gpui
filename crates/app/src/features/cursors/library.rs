//! Load artwork and prepare both kinds of preview away from the window thread.
use super::{Action, App, Arc, Cursors, Duration, PathBuf, RenderImage, Settings, art, themes};
use std::{collections::BTreeMap, path::Path};

#[derive(Default)]
pub(super) struct Library {
    pub choices: Vec<(String, String)>,
    pub entries: BTreeMap<String, Entry>,
}
pub(super) struct Entry {
    pub sprite: Arc<art::Sprite>,
    pub preview: Arc<RenderImage>,
}

fn preview(sprite: &art::Sprite, path: &Path, prefs: &Settings) -> Arc<RenderImage> {
    let mut frames = Vec::new();
    for i in 0..12 {
        let action = [Action::Move, Action::Click, Action::Typing, Action::Scroll][i / 3];
        let mut frame = sprite.frame(prefs, action, 0.12 + (i % 3) as f32 * 0.18);
        if i == 4 {
            // Never truncate an existing file through a preview symlink.
            if let Some(dir) = path.parent()
                && dir.symlink_metadata().is_ok_and(|m| m.is_dir())
            {
                let tmp = path.with_extension("png.part");
                if let Ok(mut file) = std::fs::File::create_new(&tmp) {
                    let result = frame.write_to(&mut file, image::ImageFormat::Png);
                    drop(file);
                    if result.is_err() || std::fs::rename(&tmp, path).is_err() {
                        let _ = std::fs::remove_file(tmp);
                    }
                }
            }
        }
        // GPUI's image atlas takes BGRA, not PNG channel order.
        for p in frame.pixels_mut() {
            p.0.swap(0, 2);
        }
        let delay = image::Delay::from_numer_denom_ms(120, 1);
        frames.push(image::Frame::from_parts(frame, 0, 0, delay));
    }
    Arc::new(RenderImage::new(frames))
}

fn load(dir: &Path, prefs: &Settings) -> Library {
    let mut library = Library::default();
    let previews = dir.join("previews");
    let _ = std::fs::create_dir_all(&previews);
    for (id, name) in art::list(dir) {
        match art::Sprite::load(dir, &id) {
            Ok(sprite) => {
                let preview = preview(&sprite, &previews.join(format!("{id}.png")), prefs);
                library.entries.insert(
                    id.clone(),
                    Entry {
                        sprite: Arc::new(sprite),
                        preview,
                    },
                );
                library.choices.push((id, name));
            }
            Err(error) => eprintln!("gentle-shell-gpui: cursor {id}: {error}"),
        }
    }
    library
}

pub(super) fn watch(dir: PathBuf, cx: &mut App) {
    cx.spawn(async move |cx| {
        let mut last = None;
        loop {
            let root = dir.clone();
            let prefs = cx.update(|cx| super::settings(cx));
            let (stamp, library) = cx
                .background_executor()
                .spawn(async move {
                    let key = (
                        themes::dir_stamp(&root),
                        prefs.size,
                        prefs.speed,
                        prefs.opacity,
                        prefs.trail,
                    );
                    let library = (last.as_ref() != Some(&key)).then(|| load(&root, &prefs));
                    (key, library)
                })
                .await;
            last = Some(stamp);
            if let Some(library) = library {
                cx.update(|cx| cx.global_mut::<Cursors>().library = library);
            }
            cx.background_executor().timer(Duration::from_secs(2)).await;
        }
    })
    .detach();
}
