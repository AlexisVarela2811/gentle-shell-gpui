//! The host's active terminal theme, served to the phone client (`web.rs`'s
//! `/api/theme`): resolved the way the app resolves it — the app's
//! `settings.json` choice, then Pi's, then Gentleman-Cute — over the theme
//! folders this machine has, with the embedded Gentle themes as the base so
//! the fallback always resolves. A machine without the app's `settings.json`
//! (a headless server) has no theme to follow: Gentleman-Cute, whatever Pi's
//! terminal wears. [`vars`] is the base CSS-var roles
//! `crates/server/web/app.css` consumes; derived mixes stay client-side.
//! [`presets`] is the ones a phone can choose instead (`/api/themes`), and
//! [`of_app`] what this machine tells another host (the relay's `theme`).

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use gentle_core::theme::{
    Source, builtin_themes, catalog, chosen_name, embedded_gentle, example_themes, is_theme_file,
    parse_pi_theme, pick_default,
};

use pi_rpc::remote::relay::THEME_NAME_LIMIT;

use crate::scene::{self, Scene};

type Theme = gentle_core::theme::Theme<Scene>;

/// The app's data folder, as `crates/app/src/shared/data_dir.rs` resolves it:
/// `GENTLE_SHELL_GPUI_DATA_DIR` when set (an isolated copy beside the
/// installed one), else the system's `<data dir>/gentle-shell-gpui`.
fn app_data_dir() -> Option<PathBuf> {
    const OVERRIDE: &str = "GENTLE_SHELL_GPUI_DATA_DIR";
    match std::env::var_os(OVERRIDE) {
        Some(dir) if !dir.is_empty() => Some(PathBuf::from(dir)),
        _ => dirs::data_dir().map(|dir| dir.join("gentle-shell-gpui")),
    }
}

/// The `theme` choice in the settings file at `path`; every failure
/// (missing file, unreadable, not JSON) is `None`.
fn setting_theme(path: &Path) -> Option<String> {
    let text = std::fs::read_to_string(path).ok()?;
    chosen_name(&serde_json::from_str(&text).ok()?)
}

/// Every theme file in `dir` (`*.json`, and for the app's own folder shared
/// `*.gentletheme` files too), sorted by name; unreadable files are skipped.
/// The app's reader, `crates/app/src/shared/themes.rs`, with only the scene of
/// a backdrop.
fn read_theme_dir(dir: &Path, source: Source) -> Vec<Theme> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut themes: Vec<Theme> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| is_theme_file(path, source))
        .filter_map(|path| {
            let text = std::fs::read_to_string(&path).ok()?;
            parse_pi_theme(&text, source, Some(&path), scene::parse)
        })
        .collect();
    themes.sort_by_key(|theme| theme.name.to_lowercase());
    themes
}

/// The installed `gentle-pi`'s root, resolved once: finding the launcher can
/// spawn a login shell (as the app's `themes::init` does off the main
/// thread), so never per request.
static GENTLE_ROOT: OnceLock<Option<PathBuf>> = OnceLock::new();

/// The app's settings file in `app_dir`, when this machine has the app.
fn app_settings(app_dir: Option<&Path>) -> Option<PathBuf> {
    app_dir
        .map(|dir| dir.join("settings.json"))
        .filter(|path| path.exists())
}

/// The active theme, with every path injected so tests use temp dirs: the
/// app's persisted choice, then Pi's (only where the app has settings, as
/// it is the app's own fallback), over the installed Gentle themes, the
/// user's themes and the popular schemes. The embedded Gentle themes are
/// the catalog's base, so Gentleman-Cute always exists to fall back to.
fn resolve(app_dir: Option<&Path>, agent: &Path, gentle_root: Option<&Path>) -> Theme {
    let app_settings = app_settings(app_dir);
    let persisted = app_settings.as_deref().and_then(setting_theme);
    let pi = app_settings.and_then(|_| setting_theme(&agent.join("settings.json")));
    let gentle = gentle_root
        .map(|root| read_theme_dir(&root.join("themes"), Source::Gentle))
        .unwrap_or_default();
    let mut user = read_theme_dir(&agent.join("themes"), Source::Pi);
    if let Some(dir) = app_dir {
        user.extend(read_theme_dir(&dir.join("themes"), Source::App));
    }
    let catalog = catalog(
        embedded_gentle(),
        gentle,
        user.into_iter()
            .chain(example_themes(scene::parse))
            .chain(builtin_themes())
            .collect(),
    );
    catalog[pick_default(&catalog, persisted.as_deref(), pi.as_deref())].clone()
}

/// The host's active theme for the phone client.
pub fn active() -> Theme {
    let root = GENTLE_ROOT.get_or_init(|| {
        let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("."));
        pi_rpc::resolve_backend(&home)
            .ok()
            .and_then(|spec| pi_rpc::gentle_pi_root(&spec))
    });
    resolve(
        app_data_dir().as_deref(),
        &pi_rpc::resolve_homes().agent,
        root.as_deref(),
    )
}

/// The active theme as the phone's base CSS-var roles: `name`, `light` (which
/// way the client mixes) and the nine roles `app.css` consumes, as
/// lowercase `#rrggbb`; its `scene` ([`Scene::data`]), if any; and `app`,
/// whether this host has the app whose theme it is.
pub fn vars() -> serde_json::Value {
    let mut vars = vars_of(&active());
    vars["app"] = app_settings(app_data_dir().as_deref()).is_some().into();
    vars
}

/// The theme this machine's app wears, as [`presets`] gives one; `None`
/// without the app.
pub fn of_app() -> Option<serde_json::Value> {
    app_settings(app_data_dir().as_deref())?;
    Some(vars_of(&active()))
}

/// The themes a phone can choose, in the order it lists them.
const PRESETS: [&str; 5] = [
    "Gentleman-Cute",
    "Dracula",
    "Tokyo Night",
    "Nord",
    "Catppuccin Mocha",
];

/// The animated theme listed first.
const FIRST: &str = "Rosefall Pink";

/// Scenes not offered: they paint the page 5 to 12 times over each frame, and
/// take over twice a frame's 33 ms where a canvas is drawn without a GPU
/// on a processor four times slower than a laptop's. A machine wearing one is
/// followed all the same, its scene held still ([`vars_of`]).
const TOO_HEAVY: [&str; 3] = ["heavy-rain-forest", "tube-amp", "egdev-pulso"];

/// [`PRESETS`] as [`vars`] answers one, in their embedded colors: never the
/// host's theme files, which can hold another theme under the same name. And
/// apart, as `animated`, the shipped themes with a scene but those
/// [`TOO_HEAVY`], [`FIRST`] first.
pub fn presets() -> serde_json::Value {
    let embedded: Vec<Theme> = embedded_gentle()
        .into_iter()
        .chain(builtin_themes())
        .collect();
    let themes: Vec<_> = PRESETS
        .iter()
        .filter_map(|name| embedded.iter().find(|theme| theme.name == *name))
        .map(vars_of)
        .collect();
    let mut animated = example_themes(scene::parse);
    animated.retain(|theme| {
        theme
            .background
            .as_ref()
            .is_some_and(|scene| !TOO_HEAVY.contains(&scene.name()))
    });
    animated.sort_by_key(|theme| theme.name != FIRST);
    let animated: Vec<_> = animated.iter().map(vars_of).collect();
    serde_json::json!({ "themes": themes, "animated": animated })
}

fn vars_of(theme: &Theme) -> serde_json::Value {
    let hex = |color: u32| format!("#{color:06x}");
    // No longer than another host takes it (`relay::parse_theme`).
    let name = &theme.name[..theme.name.floor_char_boundary(THEME_NAME_LIMIT)];
    let mut vars = serde_json::json!({
        "name": name,
        "light": theme.light,
        "vars": {
            "bg": hex(theme.bg),
            "fg": hex(theme.fg),
            "muted": hex(theme.muted),
            "petal": hex(theme.accent),
            "raised": hex(theme.raised),
            "warning": hex(theme.warning),
            "success": hex(theme.success),
            "info": hex(theme.info),
            "error": hex(theme.danger),
        }
    });
    if let Some(scene) = &theme.background {
        vars["scene"] = scene.data();
        if TOO_HEAVY.contains(&scene.name()) {
            vars["scene"]["speed"] = 0.0.into(); // one still picture
        }
    }
    vars
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn scratch(name: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "gentle-server-theme-{name}-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn choose(dir: &Path, theme: &str) {
        std::fs::write(
            dir.join("settings.json"),
            json!({"theme": theme}).to_string(),
        )
        .unwrap();
    }

    fn theme_dir(dir: &Path) -> PathBuf {
        let dir = dir.join("themes");
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn the_app_settings_choice_beats_pi_s() {
        let (app, agent) = (scratch("app-first"), scratch("app-first-pi"));
        choose(&app, "Nord");
        choose(&agent, "Dracula");
        assert_eq!(resolve(Some(&app), &agent, None).name, "Nord");
        let _ = std::fs::remove_dir_all(app);
        let _ = std::fs::remove_dir_all(agent);
    }

    #[test]
    fn an_unknown_name_falls_back_to_gentleman_cute() {
        let (app, agent) = (scratch("unknown"), scratch("unknown-pi"));
        choose(&app, "Gone");
        choose(&agent, "Also Gone");
        let theme = resolve(Some(&app), &agent, None);
        assert_eq!(theme.name, "Gentleman-Cute");
        assert_eq!((theme.bg, theme.accent), (0x060407, 0xf095c8));
        let _ = std::fs::remove_dir_all(app);
        let _ = std::fs::remove_dir_all(agent);
    }

    #[test]
    fn corrupt_settings_fall_through_to_pi_then_the_default() {
        let (app, agent) = (scratch("corrupt"), scratch("corrupt-pi"));
        std::fs::write(app.join("settings.json"), "{ oops").unwrap();
        choose(&agent, "Dracula");
        assert_eq!(resolve(Some(&app), &agent, None).name, "Dracula");
        std::fs::write(agent.join("settings.json"), "[").unwrap();
        assert_eq!(resolve(Some(&app), &agent, None).name, "Gentleman-Cute");
        let _ = std::fs::remove_dir_all(app);
        let _ = std::fs::remove_dir_all(agent);
    }

    #[test]
    fn a_user_theme_resolves_and_shared_files_belong_to_the_app_folder() {
        let (app, agent) = (scratch("user"), scratch("user-pi"));
        let pi_themes = theme_dir(&agent);
        std::fs::write(
            pi_themes.join("mine.json"),
            r##"{"name":"Mine","vars":{"bg":"#102030"},"colors":{"text":"#eef"}}"##,
        )
        .unwrap();
        choose(&app, "Mine");
        let mine = resolve(Some(&app), &agent, None);
        assert_eq!(
            (mine.name.as_str(), mine.bg, mine.fg),
            ("Mine", 0x102030, 0xeeeeff)
        );

        // A shared .gentletheme file: ignored in Pi's folder, read in the app's.
        let shared = r##"{"name":"Shared","vars":{"bg":"#010203"},"colors":{"text":"#dde"}}"##;
        std::fs::write(pi_themes.join("shared.gentletheme"), shared).unwrap();
        choose(&app, "Shared");
        assert_eq!(resolve(Some(&app), &agent, None).name, "Gentleman-Cute");
        let app_themes = theme_dir(&app);
        std::fs::write(app_themes.join("shared.gentletheme"), shared).unwrap();
        let shared = resolve(Some(&app), &agent, None);
        assert_eq!(
            (shared.name.as_str(), shared.bg, shared.fg),
            ("Shared", 0x010203, 0xddddee)
        );
        let _ = std::fs::remove_dir_all(app);
        let _ = std::fs::remove_dir_all(agent);
    }

    #[test]
    fn vars_is_the_exact_css_roles_with_lowercase_hex() {
        let (app, agent) = (scratch("vars"), scratch("vars-pi"));
        // The whole mapping, pinned on Gentleman-Cute's own colors.
        assert_eq!(
            vars_of(&resolve(Some(&app), &agent, None)),
            json!({
                "name": "Gentleman-Cute",
                "light": false,
                "vars": {
                    "bg": "#060407",
                    "fg": "#f6eff3",
                    "muted": "#a78e9b",
                    "petal": "#f095c8",
                    "raised": "#2a1523",
                    "warning": "#f2b86d",
                    "success": "#b4e7c7",
                    "info": "#a9c7ee",
                    "error": "#ff718f"
                }
            })
        );
        // A light theme: GitHub Light, a shipped scheme.
        choose(&app, "GitHub Light");
        let value = vars_of(&resolve(Some(&app), &agent, None));
        assert_eq!(value["name"], "GitHub Light");
        assert_eq!(value["light"], true);
        assert_eq!(value["vars"]["bg"], "#ffffff");
        assert_eq!(value["vars"]["fg"], "#1f2328");
        assert_eq!(value["vars"]["petal"], "#0969da");
        let vars = value["vars"].as_object().unwrap();
        assert_eq!(vars.len(), 9);
        for role in vars.values() {
            let hex = role.as_str().unwrap();
            let digits = hex.strip_prefix('#').unwrap_or_default();
            assert!(
                hex.len() == 7
                    && digits.len() == 6
                    && digits
                        .bytes()
                        .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()),
                "{hex} is not lowercase #rrggbb"
            );
        }
        let _ = std::fs::remove_dir_all(app);
        let _ = std::fs::remove_dir_all(agent);
    }

    #[test]
    fn a_choice_naming_an_example_theme_resolves_to_it() {
        let (app, agent) = (scratch("example"), scratch("example-pi"));
        choose(&app, "Aurora");
        let theme = resolve(Some(&app), &agent, None);
        assert_eq!(theme.name, "Aurora");
        assert_eq!(theme.bg, 0x070a14);
        assert_ne!(
            (theme.name.as_str(), theme.bg),
            ("Gentleman-Cute", 0x060407)
        );
        let _ = std::fs::remove_dir_all(app);
        let _ = std::fs::remove_dir_all(agent);
    }

    #[test]
    fn a_theme_carries_a_shipped_scene_and_nothing_else_it_draws() {
        let (app, agent) = (scratch("scene"), scratch("scene-pi"));
        choose(&app, "Mine");
        let themes = theme_dir(&app);
        let worn = |background: serde_json::Value| {
            let theme = json!({"name": "Mine", "bg": "#102030", "text": "#ddeeff",
                "background": background});
            std::fs::write(themes.join("mine.json"), theme.to_string()).unwrap();
            let vars = vars_of(&resolve(Some(&app), &agent, None));
            assert_eq!(vars["vars"]["bg"], "#102030");
            vars.get("scene").cloned()
        };
        assert_eq!(
            worn(
                json!({"scene": "koi-pond", "sky": ["#010203", "nope", "#040506"],
                "speed": 99, "veil": 0.25})
            ),
            Some(json!({"name": "koi-pond", "sky": ["#010203", "#040506"],
                "speed": 16.0, "veil": 0.25}))
        );
        assert_eq!(
            worn(json!({"scene": "koi-pond.js"})),
            Some(json!({"name": "koi-pond", "sky": [], "speed": 1.0, "veil": 0.5}))
        );
        // A sky written as CSS, as the app reads it, and no longer than a list's.
        assert_eq!(
            worn(json!({"scene": "koi-pond", "sky": "linear-gradient(#1A2a5e, red, #090f24 60%)"}))
                .unwrap()["sky"],
            json!(["#1a2a5e", "#090f24"])
        );
        let long = format!("linear-gradient({})", ["#010203"; 20].join(", "));
        assert_eq!(
            worn(json!({"scene": "koi-pond", "sky": long})).unwrap()["sky"],
            json!(vec!["#010203"; 16])
        );
        for colors_only in [
            json!({"sky": ["#010203"]}),
            json!({"scene": "mine"}),
            json!({"scene": "../koi-pond"}),
            json!({"scene": "koi-pond", "sceneCode": "SCENES.x = {}"}),
            json!({"scene": "koi-pond", "image": "koi.png"}),
            json!({"scene": "koi-pond", "video": "koi.mp4"}),
            json!({"scene": "koi-pond", "layers": [{"type": "shader", "shader": "stars"}]}),
        ] {
            assert_eq!(worn(colors_only.clone()), None, "{colors_only}");
        }
        // One too heavy for a phone is held still, whatever the theme says.
        for name in TOO_HEAVY {
            let held = worn(json!({"scene": name, "speed": 2})).unwrap();
            assert_eq!((&held["name"], &held["speed"]), (&json!(name), &json!(0.0)));
        }
        // The person's own scene file replaces the shipped one in the app.
        std::fs::write(themes.join("koi-pond.js"), "SCENES.koi = {}").unwrap();
        assert_eq!(worn(json!({"scene": "koi-pond"})), None);
        assert_eq!(worn(json!({"scene": "koi-pond.js"})), None);
        // By the name the theme writes: only one `.js` is the extension.
        assert!(worn(json!({"scene": "koi-pond.js.js"})).is_some());
        std::fs::write(themes.join("koi-pond.js.js"), "SCENES.koi = {}").unwrap();
        assert_eq!(worn(json!({"scene": "koi-pond.js.js"})), None);
        let _ = std::fs::remove_dir_all(app);
        let _ = std::fs::remove_dir_all(agent);
    }

    #[test]
    fn a_theme_with_a_long_name_still_reaches_other_machines() {
        use pi_rpc::remote::relay;
        let mut theme = resolve(None, Path::new("/nowhere"), None);
        theme.name = format!("{}é", "n".repeat(relay::THEME_NAME_LIMIT - 1));
        let read = relay::parse_theme(&relay::theme_answer("t", Some(vars_of(&theme))));
        let read = read.flatten().expect("its colors are taken");
        assert_eq!(read["name"], "n".repeat(relay::THEME_NAME_LIMIT - 1));
    }

    #[test]
    fn the_animated_themes_are_the_shipped_scenes_with_rosefall_pink_first() {
        let presets = presets();
        let animated = presets["animated"].as_array().unwrap();
        let names: Vec<_> = animated
            .iter()
            .map(|theme| theme["name"].as_str().unwrap())
            .collect();
        assert_eq!(names[..3], ["Rosefall Pink", "Aurora", "Petals"]);
        for theme in animated {
            let scene = theme["scene"]["name"].as_str().unwrap();
            assert!(crate::scene::shipped(scene).is_some(), "{scene}");
        }
        // Layers alone or a picture under the scene aren't drawn, and some
        // scenes cost a phone too much.
        for left_out in [
            "Boreal",
            "Gentle Panda Yozakura",
            "Heavy Rain Forest",
            "Tube Amp",
            "EGDEV Pulso",
        ] {
            assert!(!names.contains(&left_out), "{left_out}");
        }
        assert_eq!(names.len(), 18);
    }

    #[test]
    fn a_host_without_the_app_ignores_pi_s_terminal_theme() {
        let (app, agent) = (scratch("headless"), scratch("headless-pi"));
        choose(&agent, "Dracula");
        assert_eq!(resolve(Some(&app), &agent, None).name, "Gentleman-Cute");
        assert_eq!(resolve(None, &agent, None).name, "Gentleman-Cute");
        // With the app's settings there, even with no theme chosen, the app
        // itself wears Pi's.
        std::fs::write(app.join("settings.json"), "{}").unwrap();
        assert_eq!(resolve(Some(&app), &agent, None).name, "Dracula");
        let _ = std::fs::remove_dir_all(app);
        let _ = std::fs::remove_dir_all(agent);
    }

    #[test]
    fn no_settings_anywhere_resolves_gentleman_cute() {
        let (app, agent) = (scratch("none"), scratch("none-pi"));
        assert_eq!(resolve(Some(&app), &agent, None).name, "Gentleman-Cute");
        assert_eq!(resolve(None, &agent, None).name, "Gentleman-Cute");
        let _ = std::fs::remove_dir_all(app);
        let _ = std::fs::remove_dir_all(agent);
    }
}
