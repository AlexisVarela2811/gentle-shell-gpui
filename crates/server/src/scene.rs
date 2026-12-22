//! The scenes the desktop app ships, for the phone client to draw behind the
//! page (`crates/server/web/sky.js`): the app's own files, embedded
//! unmodified and served in one script ([`script`]). The page has the phone's
//! whole access, so nothing else runs there: a theme names one of these or
//! shows its colors alone ([`parse`]), and no scene code crosses the relay.

use std::path::Path;
use std::sync::OnceLock;

use gentle_core::theme::hex_colors;
use pi_rpc::remote::relay::THEME_SKY_LIMIT;
use serde_json::{Value, json};

/// The app's scenes (`crates/app/src/shared/backdrop/mod.rs`, `SCENES`), by name.
#[rustfmt::skip]
const SCENES: [(&str, &str); 20] = [
    ("aurora", include_str!("../../app/themes/scenes/aurora.js")),
    ("cloud-drift", include_str!("../../app/themes/scenes/cloud-drift.js")),
    ("context-rain", include_str!("../../app/themes/scenes/context-rain.js")),
    ("egdev-pulso", include_str!("../../app/themes/scenes/egdev-pulso.js")),
    ("fireflies", include_str!("../../app/themes/scenes/fireflies.js")),
    ("gentle-panda", include_str!("../../app/themes/scenes/gentle-panda.js")),
    ("heavy-rain-forest", include_str!("../../app/themes/scenes/heavy-rain-forest.js")),
    ("honu-lagoon", include_str!("../../app/themes/scenes/honu-lagoon.js")),
    ("jellyfish", include_str!("../../app/themes/scenes/jellyfish.js")),
    ("koi-pond", include_str!("../../app/themes/scenes/koi-pond.js")),
    ("lantern-night", include_str!("../../app/themes/scenes/lantern-night.js")),
    ("moonlit", include_str!("../../app/themes/scenes/moonlit.js")),
    ("neon-rain", include_str!("../../app/themes/scenes/neon-rain.js")),
    ("panda", include_str!("../../app/themes/scenes/panda.js")),
    ("petals", include_str!("../../app/themes/scenes/petals.js")),
    ("rosefall", include_str!("../../app/themes/scenes/rosefall.js")),
    ("sakura-dusk", include_str!("../../app/themes/scenes/sakura-dusk.js")),
    ("snow-cabin", include_str!("../../app/themes/scenes/snow-cabin.js")),
    ("star-voyage", include_str!("../../app/themes/scenes/star-voyage.js")),
    ("tube-amp", include_str!("../../app/themes/scenes/tube-amp.js")),
];

const KIT: &str = include_str!("../../app/src/shared/backdrop/kit.js");
const LICENSE: &str = include_str!("../../app/themes/scenes/LICENSE");

/// The scene called `name`, when this server ships it.
pub fn shipped(name: &str) -> Option<&'static str> {
    SCENES
        .iter()
        .map(|(shipped, _)| *shipped)
        .find(|shipped| *shipped == name)
}

/// `crates/server/web/scenes.js` with the kit, the scenes and their license in.
pub fn script(template: &[u8]) -> &'static [u8] {
    static SCRIPT: OnceLock<String> = OnceLock::new();
    SCRIPT
        .get_or_init(|| {
            // Each in a block, as the app runs them: their names don't clash
            // with the kit's.
            let scenes: String = SCENES
                .iter()
                .map(|(name, code)| format!("if (__name === \"{name}\") {{{code}\n}}\n"))
                .collect();
            std::str::from_utf8(template)
                .expect("scenes.js is UTF-8")
                .replace("/*{LICENSE}*/", &format!("/*\n{LICENSE}*/"))
                .replace("/*{KIT}*/", KIT)
                .replace("/*{SCENES}*/", &scenes)
        })
        .as_bytes()
}

/// A theme's scene and how it is shown.
#[derive(Clone)]
pub struct Scene {
    name: &'static str,
    /// Top to bottom; empty for none.
    sky: Vec<u32>,
    /// Seconds of scene time per second.
    speed: f64,
    /// How much it is calmed toward the theme's background, 0 to 1.
    veil: f64,
}

impl Scene {
    pub fn name(&self) -> &'static str {
        self.name
    }

    /// As the phone and other hosts read it (`relay::parse_theme`).
    pub fn data(&self) -> Value {
        let sky: Vec<_> = self.sky.iter().map(|c| format!("#{c:06x}")).collect();
        json!({"name": self.name, "sky": sky, "speed": self.speed, "veil": self.veil})
    }
}

/// The scene of a theme file's JSON (gentle-core's `background` hook), read as
/// the app does (`backdrop/model.rs`), when it is a shipped one and all the
/// theme draws. A scene of the person's own, layers, a picture or a video
/// aren't drawn on a phone: `None`, the theme's colors alone.
pub fn parse(
    theme: &Value,
    dir: Option<&Path>,
    resolve: &dyn Fn(&Value) -> Option<u32>,
) -> Option<Scene> {
    // What it doesn't say may be at the theme's top level.
    let background = theme.get("background").unwrap_or(&Value::Null);
    if ["sceneCode", "layers", "image", "video"]
        .iter()
        .any(|key| background.get(key).is_some())
    {
        return None;
    }
    let written = background
        .get("scene")
        .and_then(Value::as_str)
        .or_else(|| theme.get("wallpaper")?.as_str())?;
    let name = shipped(written.trim_end_matches(".js"))?;
    // A file of that name beside the theme is the one the app runs.
    let file = if written.ends_with(".js") {
        written.to_string()
    } else {
        format!("{name}.js")
    };
    if dir.is_some_and(|dir| dir.join(file).is_file()) {
        return None;
    }
    let mut sky: Vec<u32> = match background.get("sky") {
        Some(Value::Array(colors)) => colors.iter().filter_map(resolve).collect(),
        Some(Value::String(css)) => hex_colors(css),
        _ => theme
            .pointer("/vars/wall-sky")
            .and_then(Value::as_str)
            .map(hex_colors)
            .unwrap_or_default(),
    };
    sky.truncate(THEME_SKY_LIMIT);
    let number = |key: &str| {
        let field = background.get(key).or_else(|| theme.get(key));
        field.and_then(Value::as_f64)
    };
    Some(Scene {
        name,
        sky,
        speed: number("speed").unwrap_or(1.).clamp(0., 16.),
        veil: number("veil").unwrap_or(0.5).clamp(0., 1.),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_scene_is_read_from_the_top_of_the_theme_too_as_the_app_does() {
        let read = |theme: Value| parse(&theme, None, &|_| None).map(|scene| scene.data());
        assert_eq!(
            read(json!({"wallpaper": "aurora", "speed": 0, "veil": 1, "vars":
                {"wall-sky": "linear-gradient(#010203, #040506)"}})),
            Some(json!({"name": "aurora", "sky": ["#010203", "#040506"],
                "speed": 0.0, "veil": 1.0}))
        );
        // What the background says comes first.
        assert_eq!(
            read(json!({"wallpaper": "aurora", "speed": 0, "veil": 1,
                "vars": {"wall-sky": "#010203"},
                "background": {"scene": "petals", "sky": "#0a0b0c", "speed": 2, "veil": 0.5}})),
            Some(json!({"name": "petals", "sky": ["#0a0b0c"], "speed": 2.0, "veil": 0.5}))
        );
        assert_eq!(read(json!({"wallpaper": "mine"})), None);
        assert_eq!(read(json!({})), None);
    }

    #[test]
    fn every_scene_the_app_ships_is_embedded_unmodified_with_its_license() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../app/themes/scenes");
        let read = |path: &Path| std::fs::read_to_string(path).unwrap();
        let mut files: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(|entry| entry.unwrap().file_name().into_string().ok())
            .filter_map(|name| name.strip_suffix(".js").map(str::to_string))
            .collect();
        files.sort();
        assert_eq!(SCENES.map(|(name, _)| name).to_vec(), files);
        let script = std::str::from_utf8(script(include_bytes!("../web/scenes.js"))).unwrap();
        for name in &files {
            assert!(script.contains(&format!("if (__name === \"{name}\") {{")));
            assert!(script.contains(&read(&dir.join(format!("{name}.js")))));
        }
        assert!(script.contains(&read(&dir.join("LICENSE"))));
        assert!(script.contains(&read(&dir.join("../../src/shared/backdrop/kit.js"))));
        assert!(!script.contains("/*{"), "every mark is filled in");
    }
}
