//! Themes: the catalog (Gentle Shell's own Pi themes, the user's Pi themes,
//! popular terminal schemes), the active choice and its persistence.
//!
//! The pure model now lives in `gentle_core::theme` (the theme file format,
//! the color math, the popular schemes, the catalog merge and the selection
//! precedence); this module keeps the app side of it, with the app's
//! backdrop attached through the parse hook.
//!
//! The catalog and the selection live in the [`Themes`] gpui global. Views read
//! colors through `ui::*` and the terminal through [`term`], which take no
//! `cx`, so the resolved colors of the active theme are mirrored in a
//! process-wide lock that [`select`] and [`init`] keep in step.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, RwLock};

use gentle_core::{fonts, interface_size};
use gpui_kit::{App, Global, SharedString};
use serde_json::Value;

use crate::shared::backdrop::{self, Backdrop};
use crate::shared::ui;

pub use gentle_core::theme::{
    DEFAULT_THEME, Source, builtin_themes, embedded_gentle, mix, pick_default, same_name,
};
#[cfg(test)]
pub use gentle_core::theme::{OLED_THEME, xterm256};

/// A theme with the app's backdrop parsed in (`gentle_core::theme::Theme`).
pub type Theme = gentle_core::theme::Theme<Backdrop>;

/// Pi's theme format (`theme-schema.json`): `vars` of hex colors or 256-color
/// indices, and `colors` whose values are a hex color, an index, a var name, or
/// `""` (terminal default). Terminal colors are not part of the format, so the
/// ANSI table comes from ANSI-named vars when present, else from the roles.
///
/// App themes may also be in claude-desktop-themes' shape (`bg`, `text` and
/// `accent` at the top) and carry a backdrop; `file` is where the theme was
/// read from, whose folder holds the backdrop's files.
pub fn parse_pi_theme(text: &str, source: Source, file: Option<&Path>) -> Option<Theme> {
    gentle_core::theme::parse_pi_theme(text, source, file, |value, dir, resolve| {
        backdrop::model::parse(value, dir, resolve)
    })
}

/// Every theme file in `dir` (`*.json`, and for the app's own folder shared
/// `*.gentletheme` files too), sorted by name; unreadable files are skipped.
pub fn read_theme_dir(dir: &Path, source: Source) -> Vec<Theme> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut themes: Vec<Theme> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| gentle_core::theme::is_theme_file(p, source))
        .filter_map(|p| parse_pi_theme(&std::fs::read_to_string(&p).ok()?, source, Some(&p)))
        .collect();
    themes.sort_by_key(|t| t.name.to_lowercase());
    themes
}

// ── Catalog and selection ──────────────────────────────────────────────────

pub fn example_themes() -> Vec<Theme> {
    gentle_core::theme::example_themes(|value, dir, resolve| {
        backdrop::model::parse(value, dir, resolve)
    })
}

/// The example themes' files as shipped, for agents to read as references.
pub fn example_theme_texts() -> &'static [&'static str] {
    gentle_core::theme::EXAMPLES
}

/// Gentle Shell's themes (installed files over the embedded copies), then the
/// user's Pi and app themes, then the example app themes and the popular
/// schemes. Names are unique, first wins.
pub fn load_catalog(gentle: Vec<Theme>, user: Vec<Theme>) -> Vec<Theme> {
    gentle_core::theme::catalog(
        embedded_gentle(),
        gentle,
        user.into_iter()
            .chain(example_themes())
            .chain(builtin_themes())
            .collect(),
    )
}

/// The app's own themes folder: `<app data dir>/themes/` (`shared::data_dir`).
pub fn app_themes_dir() -> Option<PathBuf> {
    super::data_dir::app().map(|dir| dir.join("themes"))
}

/// The user's themes: Pi's folder, then the app's.
fn read_user_themes(agent: &Path) -> Vec<Theme> {
    let mut themes = read_theme_dir(&agent.join("themes"), Source::Pi);
    if let Some(dir) = app_themes_dir() {
        themes.extend(read_theme_dir(&dir, Source::App));
    }
    themes
}

/// A cheap fingerprint of a themes folder: each file with its size and
/// modification time, so a poll notices themes (and their scenes and
/// images) added, edited or removed. Folders (the app's `previews` and
/// `examples`) don't count: no theme lives in them.
pub(crate) fn dir_stamp(dir: &Path) -> Vec<(PathBuf, u64, Option<std::time::SystemTime>)> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut stamp: Vec<_> = entries
        .flatten()
        .filter_map(|e| {
            let meta = e.metadata().ok().filter(|m| m.is_file())?;
            Some((e.path(), meta.len(), meta.modified().ok()))
        })
        .collect();
    stamp.sort();
    stamp
}

/// `<app data dir>/settings.json` (`shared::data_dir`).
pub fn store_path() -> Option<PathBuf> {
    super::data_dir::app().map(|dir| dir.join("settings.json"))
}

fn read_settings(path: &Path) -> Option<Value> {
    serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()
}

fn read_theme_key(path: &Path) -> Option<String> {
    let value = read_settings(path)?;
    gentle_core::theme::chosen_name(&value)
}

/// The persisted choice in the app's settings file.
pub fn read_persisted(path: &Path) -> Option<String> {
    read_theme_key(path)
}

/// The persisted Appearance sliders. Each key is read on its own and
/// clamped to 0–1; a missing or unreadable one (a settings file from
/// before the slider existed) takes its default.
pub fn read_glass(path: &Path) -> Glass {
    let settings = read_settings(path);
    let key = |name: &str, default: f32| {
        settings
            .as_ref()
            .and_then(|s| s.get(name)?.as_f64())
            .map_or(default, |v| (v as f32).clamp(0., 1.))
    };
    let d = Glass::DEFAULT;
    Glass {
        transparency: key(Glass::TRANSPARENCY, d.transparency),
        blur: key(Glass::BLUR, d.blur),
        opacity: key(Glass::OPACITY, d.opacity),
    }
}

/// The persisted interface size in percent (`interfaceScale` holds the
/// factor, `1.25` for 125 %), rounded and kept in range.
pub fn read_interface_size(path: &Path) -> Option<u16> {
    interface_size::from_factor(read_key(path, "interfaceScale")?.as_f64()?)
}

/// Pi's `settings.json` `theme` in the agent dir.
pub fn read_pi_setting(agent: &Path) -> Option<String> {
    read_theme_key(&agent.join("settings.json"))
}

/// `key` of the app's settings file, if the file and the key exist.
pub(crate) fn read_key(path: &Path, key: &str) -> Option<Value> {
    read_settings(path)?.get(key).cloned()
}

/// The settings file's keys, to change some and write it back: none when the
/// file doesn't exist yet, an error when it exists but can't be read or isn't
/// a JSON object, so a save never replaces settings it couldn't read.
fn settings_to_update(path: &Path) -> std::io::Result<serde_json::Map<String, Value>> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Default::default()),
        Err(err) => return Err(err),
    };
    match serde_json::from_str(&text) {
        Ok(Value::Object(object)) => Ok(object),
        Ok(_) => Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("{} isn't a JSON object", path.display()),
        )),
        Err(err) => Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("{}: {err}", path.display()),
        )),
    }
}

/// Write the settings file through a temporary file and a rename, so a crash
/// mid-write leaves the old file whole.
fn write_settings(path: &Path, object: serde_json::Map<String, Value>) -> std::io::Result<()> {
    let dir = path.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir)?;
    let text =
        serde_json::to_string_pretty(&Value::Object(object)).map_err(std::io::Error::other)?;
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or_default();
    let temp = dir.join(format!("settings.json.{}-{nanos}.tmp", std::process::id()));
    let written = std::fs::write(&temp, text + "\n").and_then(|()| std::fs::rename(&temp, path));
    if written.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    written
}

/// One write at a time to the app's settings file: a read-modify-write by
/// two writers at once would let one revert the other's key.
static SETTINGS_WRITING: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Read the settings object, apply `change`, and write it back while holding
/// the settings lock, so concurrent writes of different keys all persist.
fn update_settings(
    path: &Path,
    change: impl FnOnce(&mut serde_json::Map<String, Value>),
) -> std::io::Result<()> {
    let _guard = SETTINGS_WRITING.lock().unwrap_or_else(|e| e.into_inner());
    let mut object = settings_to_update(path)?;
    change(&mut object);
    write_settings(path, object)
}

/// Set `key` in the app's settings file, keeping every other key.
pub(crate) fn write_key(path: &Path, key: &str, new: Value) -> std::io::Result<()> {
    write_keys(path, [(key, new)])
}

/// Set several keys in the app's settings file in one write, keeping every
/// other key.
fn write_keys<'a>(
    path: &Path,
    keys: impl IntoIterator<Item = (&'a str, Value)>,
) -> std::io::Result<()> {
    // Resolve the iterator before taking the lock: caller code never runs
    // under it.
    let keys: Vec<_> = keys.into_iter().collect();
    update_settings(path, |object| {
        for (key, new) in keys {
            object.insert(key.to_string(), new);
        }
    })
}

/// Set `theme` in the app's settings file, keeping every other key.
pub fn write_persisted(path: &Path, name: &str) -> std::io::Result<()> {
    write_key(path, "theme", Value::String(name.to_string()))
}

/// The theme of who opens the app for the first time.
const FIRST_THEME: &str = "Rosefall Pink";

/// Keep [`FIRST_THEME`] as the choice, unless one is kept already or the
/// settings file can't be read.
pub fn write_first(path: &Path) -> std::io::Result<()> {
    if settings_to_update(path)?.contains_key("theme") {
        return Ok(());
    }
    write_persisted(path, FIRST_THEME)
}

/// Set the three Appearance sliders in the app's settings file, keeping every
/// other key.
pub fn write_glass(path: &Path, glass: Glass) -> std::io::Result<()> {
    // Two decimals: the sliders' step, and no float noise in the file.
    let rounded = |v: f32| Value::from((f64::from(v.clamp(0., 1.)) * 100.).round() / 100.);
    write_keys(
        path,
        [
            (Glass::TRANSPARENCY, rounded(glass.transparency)),
            (Glass::BLUR, rounded(glass.blur)),
            (Glass::OPACITY, rounded(glass.opacity)),
        ],
    )
}

/// Set `interfaceScale` (the factor) in the app's settings file, keeping every
/// other key.
pub fn write_interface_size(path: &Path, percent: u16) -> std::io::Result<()> {
    write_key(
        path,
        "interfaceScale",
        Value::from(interface_size::factor(percent)),
    )
}

/// A font the user can choose; each has its own `settings.json` key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FontSlot {
    /// Text of the interface.
    Interface,
    /// Monospace text of the interface: cards, editor, diffs.
    Code,
    /// Terminal panes; follows the code font when unset.
    Terminal,
}

impl FontSlot {
    pub const ALL: [FontSlot; 3] = [FontSlot::Interface, FontSlot::Code, FontSlot::Terminal];
    /// Whether the slot has a size of its own. The interface has none: its
    /// text follows Interface size (the zoom), which also sets the rem.
    pub fn has_size(self) -> bool {
        self != FontSlot::Interface
    }

    /// The key in the app's settings file.
    pub fn key(self) -> &'static str {
        match self {
            FontSlot::Interface => "interfaceFont",
            FontSlot::Code => "codeFont",
            FontSlot::Terminal => "terminalFont",
        }
    }

    /// The key of the slot's size in the app's settings file. The
    /// interface's is legacy: never read, and removed on the next write.
    pub fn size_key(self) -> &'static str {
        match self {
            FontSlot::Interface => "interfaceFontSize",
            FontSlot::Code => "codeFontSize",
            FontSlot::Terminal => "terminalFontSize",
        }
    }

    /// The size, in px at 100 % zoom, the app used before sizes were chosen;
    /// the interface's is the rem at 100 %, and never changes.
    pub fn default_size(self) -> f32 {
        match self {
            FontSlot::Interface => fonts::DEFAULT_INTERFACE_SIZE,
            FontSlot::Code => fonts::DEFAULT_CODE_SIZE,
            FontSlot::Terminal => fonts::DEFAULT_TERMINAL_SIZE,
        }
    }
}

/// The persisted family for `slot`, trimmed; absent, blank or not a string
/// is the default.
pub fn read_font(path: &Path, slot: FontSlot) -> Option<String> {
    match read_key(path, slot.key())? {
        Value::String(name) => fonts::normalize(&name),
        _ => None,
    }
}

/// The persisted families and sizes (families not yet checked against the
/// installed ones); invalid values are the defaults.
pub fn read_fonts(path: &Path) -> Fonts {
    let mut fonts = Fonts::default();
    for slot in FontSlot::ALL {
        fonts.set(slot, read_font(path, slot).map(SharedString::from));
        if !slot.has_size() {
            continue;
        }
        let size = read_key(path, slot.size_key())
            .and_then(|v| v.as_f64())
            .and_then(fonts::normalize_size)
            .unwrap_or_else(|| slot.default_size());
        fonts.set_size(slot, size);
    }
    fonts
}

/// Write every font family and size in one read-modify-write, keeping every
/// other key. Defaults remove their keys, and so does the interface's
/// legacy size (it has no size of its own).
pub fn write_fonts(path: &Path, fonts: &Fonts) -> std::io::Result<()> {
    update_settings(path, |object| {
        for slot in FontSlot::ALL {
            match fonts.get(slot).and_then(|f| fonts::normalize(f)) {
                Some(name) => object.insert(slot.key().to_string(), Value::String(name)),
                None => object.remove(slot.key()),
            };
            match fonts
                .size_ref(slot)
                .and_then(|s| fonts::normalize_size(f64::from(s)))
            {
                Some(size) => object.insert(slot.size_key().to_string(), Value::from(size)),
                None => object.remove(slot.size_key()),
            };
        }
    })
}

// ── Active theme ───────────────────────────────────────────────────────────

/// The terminal's view of the active theme.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TermColors {
    pub ansi: [u32; 16],
    pub fg: u32,
    pub bg: u32,
    pub dim_fg: u32,
    pub cursor: u32,
}

impl TermColors {
    pub fn new(theme: &Theme) -> Self {
        Self {
            ansi: theme.ansi,
            fg: theme.fg,
            bg: theme.bg,
            dim_fg: theme.muted,
            cursor: theme.cursor,
        }
    }
}

struct Resolved {
    palette: ui::Palette,
    term: TermColors,
    /// The theme's `solid` flag, for effects that follow the theme (the
    /// start banner tints itself in solid themes).
    solid: bool,
    /// Nothing shows through the window ([`gentle_core::glass::opaque`]):
    /// [`window_background`].
    opaque: bool,
}

impl Resolved {
    fn new(theme: &Theme, glass: Glass) -> Self {
        Self {
            palette: ui::Palette::new(theme, glass),
            term: TermColors::new(theme),
            solid: theme.solid,
            opaque: gentle_core::glass::opaque(
                theme.solid || theme.oled,
                glass.transparency.clamp(0., 1.),
                cfg!(target_os = "windows"),
            ),
        }
    }
}

/// Window transparency until the user moves the slider: clear enough for the
/// desktop blur to show through every pane, as in Tern. Linux compositors
/// rarely blur behind a window (GPUI's X11 backend never does, Wayland only
/// with a blur protocol), so the desktop would read through sharp: there the
/// glass starts nearly solid.
pub const DEFAULT_TRANSPARENCY: f32 = if cfg!(target_os = "linux") { 0.15 } else { 0.6 };

/// The Appearance sliders, each 0–1 (shown as 0–100 %).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Glass {
    /// How much shows through the glass: the chrome (title bar, the gaps
    /// between panes) and the text areas alike (`ui::Palette::new`).
    pub transparency: f32,
    /// How soft the theme's own background picture is (`backdrop`): 0 is
    /// sharp. Themes without a picture or scene have nothing to blur.
    pub blur: f32,
    /// How opaque the areas that always hold text are, from Transparency's
    /// glass (0) to opaque (1).
    pub opacity: f32,
}

impl Glass {
    pub const TRANSPARENCY: &str = "transparency";
    pub const BLUR: &str = "blur";
    pub const OPACITY: &str = "opacity";

    /// Out of the box: Opacity adds nothing, so the panes are as clear as
    /// Transparency says; the theme's picture stays as its author drew it.
    pub const DEFAULT: Self = Self {
        transparency: DEFAULT_TRANSPARENCY,
        blur: 0.,
        opacity: 0.,
    };
}

/// The resolved active theme; Gentleman-Cute until [`init`] runs.
static ACTIVE: LazyLock<RwLock<Resolved>> = LazyLock::new(|| {
    let cute = embedded_gentle()
        .into_iter()
        .find(|t| t.name == DEFAULT_THEME)
        .expect("Gentleman-Cute is embedded");
    RwLock::new(Resolved::new(&cute, Glass::DEFAULT))
});

/// Read the active UI palette.
pub fn palette<R>(read: impl FnOnce(&ui::Palette) -> R) -> R {
    let active = ACTIVE.read().unwrap_or_else(|e| e.into_inner());
    read(&active.palette)
}

/// Read the active terminal colors.
pub fn term<R>(read: impl FnOnce(&TermColors) -> R) -> R {
    let active = ACTIVE.read().unwrap_or_else(|e| e.into_inner());
    read(&active.term)
}

/// Whether the active theme renders solid, non-glass surfaces (`"solid":
/// true` in its file).
pub fn solid() -> bool {
    let active = ACTIVE.read().unwrap_or_else(|e| e.into_inner());
    active.solid
}

/// The system backdrop the app's windows ask for: Windows' acrylic blur
/// only while something shows through the window
/// ([`gentle_core::glass::opaque`]), since it makes dragging the window
/// lag; the blur everywhere else.
pub fn window_background() -> gpui_kit::WindowBackgroundAppearance {
    let opaque = ACTIVE.read().unwrap_or_else(|e| e.into_inner()).opaque;
    if cfg!(target_os = "windows") && opaque {
        gpui_kit::WindowBackgroundAppearance::Opaque
    } else {
        gpui_kit::WindowBackgroundAppearance::Blurred
    }
}

fn install(theme: &Theme, glass: Glass) {
    *ACTIVE.write().unwrap_or_else(|e| e.into_inner()) = Resolved::new(theme, glass);
}

/// The catalog, the active theme, the Appearance sliders and the interface
/// size, for pickers.
pub struct Themes {
    pub catalog: Vec<Theme>,
    pub active: usize,
    pub glass: Glass,
    /// The interface size in percent (`gentle_core::interface_size`).
    pub interface_size: u16,
    /// The fonts in use: only families that are installed.
    pub fonts: Fonts,
}

/// The effective font choices; `None` is the default of each surface.
/// Family and size are independent per slot: only the terminal *family*
/// follows the code font when unset, never its size.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Fonts {
    pub interface: Option<SharedString>,
    pub code: Option<SharedString>,
    pub terminal: Option<SharedString>,
    /// Sizes in px at 100 % zoom; `None` is the slot's default. The
    /// interface has no size of its own (see [`FontSlot::has_size`]).
    pub code_size: Option<f32>,
    pub terminal_size: Option<f32>,
}

impl Fonts {
    pub fn get(&self, slot: FontSlot) -> Option<&SharedString> {
        match slot {
            FontSlot::Interface => self.interface.as_ref(),
            FontSlot::Code => self.code.as_ref(),
            FontSlot::Terminal => self.terminal.as_ref(),
        }
    }

    /// Choose the family of `slot`; `None` is the default.
    pub fn set(&mut self, slot: FontSlot, family: Option<SharedString>) {
        *self.slot_mut(slot) = family;
    }

    /// The terminal family: its own, else the code font's.
    pub fn terminal_family(&self) -> Option<&SharedString> {
        self.terminal.as_ref().or(self.code.as_ref())
    }

    /// The size of `slot` in px at 100 % zoom (its default when unset).
    pub fn size(&self, slot: FontSlot) -> f32 {
        self.size_ref(slot).unwrap_or_else(|| slot.default_size())
    }

    /// Choose the size of `slot`. Out-of-range sizes clamp to the limits;
    /// NaN and the slot's default size both mean the default. The interface
    /// has no size of its own, so it ignores this.
    pub fn set_size(&mut self, slot: FontSlot, size: f32) {
        let size = fonts::clamp_size(f64::from(size)).filter(|s| *s != slot.default_size());
        if let Some(stored) = self.size_mut(slot) {
            *stored = size;
        }
    }

    fn size_ref(&self, slot: FontSlot) -> Option<f32> {
        match slot {
            FontSlot::Interface => None,
            FontSlot::Code => self.code_size,
            FontSlot::Terminal => self.terminal_size,
        }
    }

    fn size_mut(&mut self, slot: FontSlot) -> Option<&mut Option<f32>> {
        match slot {
            FontSlot::Interface => None,
            FontSlot::Code => Some(&mut self.code_size),
            FontSlot::Terminal => Some(&mut self.terminal_size),
        }
    }

    fn slot_mut(&mut self, slot: FontSlot) -> &mut Option<SharedString> {
        match slot {
            FontSlot::Interface => &mut self.interface,
            FontSlot::Code => &mut self.code,
            FontSlot::Terminal => &mut self.terminal,
        }
    }
}

impl Global for Themes {}

impl Themes {
    pub fn active_theme(&self) -> &Theme {
        &self.catalog[self.active]
    }
}

/// Load the catalog, pick the starting theme and apply it. The installed
/// `gentle-pi` themes are located off the main thread (finding the launcher
/// can take a login shell) and merged in when found.
pub fn init(cx: &mut App) {
    let agent = pi_rpc::resolve_homes().agent;
    let store = store_path();
    let persisted = store.as_deref().and_then(read_persisted);
    let glass = store.as_deref().map_or(Glass::DEFAULT, read_glass);
    let interface_size = store
        .as_deref()
        .and_then(read_interface_size)
        .unwrap_or(interface_size::DEFAULT);
    let mut chosen = store.as_deref().map(read_fonts).unwrap_or_default();
    let mut names = None;
    for slot in FontSlot::ALL {
        if let Some(stored) = chosen.get(slot).cloned() {
            let names = names.get_or_insert_with(|| cx.text_system().all_font_names());
            let found =
                fonts::installed(&stored, names).map(|name| SharedString::from(name.to_string()));
            chosen.set(slot, found);
        }
    }
    let pi = read_pi_setting(&agent);
    let catalog = load_catalog(Vec::new(), read_user_themes(&agent));
    let active = pick_default(&catalog, persisted.as_deref(), pi.as_deref());
    install(&catalog[active], glass);
    cx.set_global(Themes {
        catalog,
        active,
        glass,
        interface_size,
        fonts: chosen,
    });
    ui::apply_theme(cx);
    backdrop::init(cx);

    cx.spawn(async move |cx| {
        let gentle = cx
            .background_executor()
            .spawn(async move {
                let cwd = dirs::home_dir().unwrap_or_else(|| PathBuf::from("."));
                pi_rpc::resolve_backend(&cwd)
                    .ok()
                    .and_then(|spec| pi_rpc::gentle_pi_root(&spec))
                    .map(|root| read_theme_dir(&root.join("themes"), Source::Gentle))
                    .unwrap_or_default()
            })
            .await;
        if gentle.is_empty() {
            return;
        }
        cx.update(|cx| merge_gentle(gentle, persisted, pi, cx));
    })
    .detach();
    watch_user_themes(agent, cx);
}

/// How often the user's theme folders are checked for new or edited themes
/// (an agent writing one, say).
const THEME_POLL: std::time::Duration = std::time::Duration::from_secs(2);

/// Re-read Pi's and the app's theme folders whenever their files change, so
/// a theme shows up in the picker (and an edited active theme applies)
/// without a restart, and keep the previews of the app's themes current
/// (`backdrop::preview`), so the agent that wrote one can look at it.
fn watch_user_themes(agent: PathBuf, cx: &mut App) {
    let app_dir = app_themes_dir();
    let dirs: Vec<PathBuf> = std::iter::once(agent.join("themes"))
        .chain(app_dir.clone())
        .collect();
    cx.spawn(async move |cx| {
        fn stamp(dirs: &[PathBuf]) -> Vec<Vec<(PathBuf, u64, Option<std::time::SystemTime>)>> {
            dirs.iter().map(|d| dir_stamp(d)).collect()
        }
        // Previews are drawn off the UI thread, after the themes apply.
        let preview = |user: Vec<Theme>, mut drawn: HashMap<String, Theme>| {
            let dir = app_dir.clone();
            async move {
                if let Some(dir) = dir {
                    backdrop::preview::refresh(&user, &dir, &mut drawn);
                }
                drawn
            }
        };
        let agent_now = agent.clone();
        let user = cx
            .background_executor()
            .spawn(async move { read_user_themes(&agent_now) })
            .await;
        let mut drawn = cx
            .background_executor()
            .spawn(preview(user, HashMap::new()))
            .await;
        let mut last = stamp(&dirs);
        loop {
            cx.background_executor().timer(THEME_POLL).await;
            crate::shared::diagnostics::tick();
            let (dirs_now, agent_now) = (dirs.clone(), agent.clone());
            let last_seen = last.clone();
            // Only a change re-reads (and re-parses) the themes.
            let changed = cx
                .background_executor()
                .spawn(async move {
                    let now = stamp(&dirs_now);
                    (now != last_seen).then(|| (now, read_user_themes(&agent_now)))
                })
                .await;
            let Some((now, user)) = changed else {
                continue;
            };
            last = now;
            cx.update(|cx| replace_user_themes(user.clone(), cx));
            drawn = cx.background_executor().spawn(preview(user, drawn)).await;
        }
    })
    .detach();
}

/// Swap the user's themes in, keeping the active one by name (re-applying
/// it when its file changed, or falling back to the default when it's gone).
fn replace_user_themes(user: Vec<Theme>, cx: &mut App) {
    let themes = cx.global::<Themes>();
    let before = themes.active_theme().clone();
    let (glass, interface_size) = (themes.glass, themes.interface_size);
    let chosen = themes.fonts.clone();
    let gentle: Vec<Theme> = themes
        .catalog
        .iter()
        .filter(|t| t.source == Source::Gentle)
        .cloned()
        .collect();
    let catalog = load_catalog(gentle, user);
    let active = catalog
        .iter()
        .position(|t| same_name(&t.name, &before.name))
        .unwrap_or_else(|| pick_default(&catalog, None, None));
    let changed = catalog[active] != before;
    if changed {
        install(&catalog[active], glass);
    }
    cx.set_global(Themes {
        catalog,
        active,
        glass,
        interface_size,
        fonts: chosen,
    });
    if changed {
        ui::apply_theme(cx);
    }
    cx.refresh_windows();
}

/// Add a shared theme (a `.gentletheme` file's text) to the app's themes
/// folder and switch to it. Its name, or why it couldn't be added.
pub fn install_shared(text: &str, cx: &mut App) -> Result<String, String> {
    let theme = parse_pi_theme(text, Source::App, None)
        .ok_or("That isn't a theme file: it needs at least a \"name\".")?;
    let dir = app_themes_dir().ok_or("There's no data folder to keep themes in.")?;
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let path = dir.join(format!(
        "{}.{}",
        backdrop::model::file_stem(&theme.name),
        backdrop::SHARE_EXTENSION
    ));
    std::fs::write(&path, text).map_err(|e| e.to_string())?;
    replace_user_themes(read_user_themes(&pi_rpc::resolve_homes().agent), cx);
    let index = cx
        .global::<Themes>()
        .catalog
        .iter()
        .position(|t| t.file.as_deref() == Some(path.as_path()));
    if let Some(index) = index {
        select(index, cx);
    }
    Ok(theme.name)
}

/// `theme` as one file to share (`<stem>.gentletheme`): its file with the
/// scene and image put inside. App themes only; `None` for the others.
pub fn share_text(theme: &Theme) -> Option<Result<(String, String), String>> {
    if theme.source != Source::App {
        return None;
    }
    let stem = backdrop::model::file_stem(&theme.name);
    let text = match &theme.file {
        Some(file) => {
            let text = std::fs::read_to_string(file).map_err(|e| e.to_string());
            let dir = file.parent().unwrap_or(Path::new("."));
            text.and_then(|text| backdrop::model::bundle(&text, dir))
        }
        // An example: its scene is built in, so the file is already whole.
        None => example_theme_texts()
            .iter()
            .find(|text| {
                parse_pi_theme(text, Source::App, None).is_some_and(|t| t.name == theme.name)
            })
            .map(|text| text.to_string())
            .ok_or_else(|| "This theme has no file.".to_string()),
    };
    Some(text.map(|text| (stem, text)))
}

/// Swap the installed Gentle themes in, re-applying when the active one changed.
fn merge_gentle(gentle: Vec<Theme>, persisted: Option<String>, pi: Option<String>, cx: &mut App) {
    let themes = cx.global::<Themes>();
    let before = themes.active_theme().clone();
    let (glass, interface_size) = (themes.glass, themes.interface_size);
    let chosen = themes.fonts.clone();
    let explicit =
        themes.active != pick_default(&themes.catalog, persisted.as_deref(), pi.as_deref());
    let user: Vec<Theme> = themes
        .catalog
        .iter()
        .filter(|t| matches!(t.source, Source::Pi | Source::App))
        .cloned()
        .collect();
    let catalog = load_catalog(gentle, user);
    // A choice made this session stays; otherwise re-resolve, since a
    // persisted name may only exist in the installed files.
    let active = if explicit {
        catalog
            .iter()
            .position(|t| same_name(&t.name, &before.name))
            .unwrap_or(0)
    } else {
        pick_default(&catalog, persisted.as_deref(), pi.as_deref())
    };
    let changed = catalog[active] != before;
    if changed {
        install(&catalog[active], glass);
    }
    cx.set_global(Themes {
        catalog,
        active,
        glass,
        interface_size,
        fonts: chosen,
    });
    if changed {
        ui::apply_theme(cx);
    }
    cx.refresh_windows();
}

/// Apply the catalog theme at `index` everywhere and persist the choice.
pub fn select(index: usize, cx: &mut App) {
    let themes = cx.global_mut::<Themes>();
    let Some(theme) = themes.catalog.get(index).cloned() else {
        return;
    };
    themes.active = index;
    let glass = themes.glass;
    install(&theme, glass);
    ui::apply_theme(cx);
    cx.refresh_windows();
    if let Some(path) = store_path() {
        let name = theme.name.clone();
        cx.background_executor()
            .spawn(async move {
                let _ = write_persisted(&path, &name);
            })
            .detach();
    }
}

/// Apply the Appearance sliders to every window (re-tinting the glass and
/// re-blurring the theme's picture); `persist` writes them to the settings
/// file (the sliders persist on release, not on every drag).
pub fn set_glass(glass: Glass, persist: bool, cx: &mut App) {
    let glass = Glass {
        transparency: glass.transparency.clamp(0., 1.),
        blur: glass.blur.clamp(0., 1.),
        opacity: glass.opacity.clamp(0., 1.),
    };
    let themes = cx.global_mut::<Themes>();
    let before = themes.glass;
    themes.glass = glass;
    // Blur only changes the backdrop, not the palette.
    if (before.transparency, before.opacity) != (glass.transparency, glass.opacity) {
        let theme = themes.active_theme().clone();
        install(&theme, glass);
        ui::apply_theme(cx);
    }
    cx.refresh_windows();
    if persist && let Some(path) = store_path() {
        cx.background_executor()
            .spawn(async move {
                let _ = write_glass(&path, glass);
            })
            .detach();
    }
}

/// Resize the interface in every window to `percent` (kept in range) and
/// persist it: `ui::apply_theme` turns it into the rem size.
pub fn set_interface_size(percent: u16, cx: &mut App) {
    let percent = interface_size::clamp(percent);
    let themes = cx.global_mut::<Themes>();
    if themes.interface_size == percent {
        return;
    }
    themes.interface_size = percent;
    ui::apply_theme(cx);
    cx.refresh_windows();
    if let Some(path) = store_path() {
        cx.background_executor()
            .spawn(async move {
                let _ = write_interface_size(&path, percent);
            })
            .detach();
    }
}

/// Serial of the latest `apply_fonts`; a queued write that is no longer the
/// latest is skipped, since the newer one carries the complete state.
static FONTS_WRITE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static FONTS_WRITING: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Apply `fonts` to the whole app and persist them: one global refresh and
/// one grouped write, however many slots changed. A no-op when nothing
/// changed. The caller passes only installed families.
pub fn apply_fonts(fonts: Fonts, cx: &mut App) {
    use std::sync::atomic::Ordering;
    let themes = cx.global_mut::<Themes>();
    if themes.fonts == fonts {
        return;
    }
    themes.fonts = fonts.clone();
    ui::apply_theme(cx);
    cx.refresh_windows();
    if let Some(path) = store_path() {
        let serial = FONTS_WRITE.fetch_add(1, Ordering::SeqCst) + 1;
        cx.background_executor()
            .spawn(async move {
                let _guard = FONTS_WRITING.lock().unwrap_or_else(|e| e.into_inner());
                if FONTS_WRITE.load(Ordering::SeqCst) == serial {
                    let _ = write_fonts(&path, &fonts);
                }
            })
            .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "gentle-themes-{name}-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn persisting_keeps_other_keys() {
        let dir = scratch("persist");
        let path = dir.join("nested").join("settings.json");
        write_persisted(&path, "Nord").unwrap();
        assert_eq!(read_persisted(&path).as_deref(), Some("Nord"));
        std::fs::write(&path, r#"{"keep": 1, "theme": "Nord"}"#).unwrap();
        write_persisted(&path, "Dracula").unwrap();
        let value: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(value["keep"], 1);
        assert_eq!(value["theme"], "Dracula");
        // Theme and the Appearance sliders share the file without clobbering
        // each other.
        let glass = Glass {
            transparency: 0.456_7,
            blur: 0.3,
            opacity: 0.8,
        };
        write_glass(&path, glass).unwrap();
        write_persisted(&path, "Nord").unwrap();
        assert_eq!(read_persisted(&path).as_deref(), Some("Nord"));
        let read = read_glass(&path);
        assert_eq!(
            (read.transparency, read.blur, read.opacity),
            (0.46, 0.3, 0.8)
        );
        // Out-of-range values clamp; a file from before Blur and Opacity
        // existed keeps its transparency and takes their defaults.
        std::fs::write(&path, r#"{"transparency": 7}"#).unwrap();
        let read = read_glass(&path);
        assert_eq!(read.transparency, 1.);
        assert_eq!(
            (read.blur, read.opacity),
            (Glass::DEFAULT.blur, Glass::DEFAULT.opacity)
        );
        assert_eq!(read_glass(&dir.join("missing.json")), Glass::DEFAULT);
        // The interface size shares it too, stored as a factor.
        assert_eq!(read_interface_size(&path), None);
        write_interface_size(&path, 125).unwrap();
        assert_eq!(read_glass(&path).transparency, 1.);
        assert_eq!(read_interface_size(&path), Some(125));
        let value: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(value["interfaceScale"], 1.25);
        std::fs::write(&path, r#"{"interfaceScale": "big"}"#).unwrap();
        assert_eq!(read_interface_size(&path), None);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A settings file that doesn't parse (a hand edit with a trailing comma)
    /// is left as it is: the save fails instead of replacing every setting
    /// with the one being written.
    #[test]
    fn saving_a_setting_leaves_a_settings_file_that_does_not_parse() {
        let dir = scratch("unparseable");
        let path = dir.join("settings.json");
        let before = "{\n  \"theme\": \"Clay\",\n  \"onboarding\": {\"done\": true},\n}\n";
        std::fs::write(&path, before).unwrap();

        let glass = Glass {
            transparency: 0.5,
            blur: 0.5,
            opacity: 0.5,
        };
        assert!(write_glass(&path, glass).is_err());
        assert!(write_fonts(&path, &Fonts::default()).is_err());

        assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Valid JSON that isn't an object is left as it is too.
    #[test]
    fn saving_a_setting_leaves_a_settings_file_that_is_not_an_object() {
        let dir = scratch("not-object");
        let path = dir.join("settings.json");
        std::fs::write(&path, "[\"theme\"]\n").unwrap();

        assert!(write_persisted(&path, "Nord").is_err());

        assert_eq!(std::fs::read_to_string(&path).unwrap(), "[\"theme\"]\n");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A save leaves no temporary file next to the settings.
    #[test]
    fn saving_a_setting_leaves_only_the_settings_file() {
        let dir = scratch("only-settings");
        let path = dir.join("settings.json");
        write_persisted(&path, "Nord").unwrap();
        write_fonts(&path, &Fonts::default()).unwrap();

        let names: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(names, ["settings.json"]);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// The first theme is a choice like any other: it wins over Pi's own, also
    /// when the installed themes come in.
    #[gpui_kit::test]
    fn the_first_theme_wins_over_the_one_in_pi(cx: &mut gpui_kit::TestAppContext) {
        let dir = scratch("first");
        let path = dir.join("settings.json");
        write_first(&path).unwrap();
        let (kept, pi) = (read_persisted(&path), Some("Nord".to_string()));
        std::fs::remove_dir_all(dir).unwrap();

        let catalog = load_catalog(Vec::new(), Vec::new());
        let active = pick_default(&catalog, kept.as_deref(), pi.as_deref());
        assert_eq!(catalog[active].name, "Rosefall Pink");
        cx.update(|cx| {
            cx.set_global(Themes {
                catalog,
                active,
                glass: Glass::DEFAULT,
                interface_size: interface_size::DEFAULT,
                fonts: Fonts::default(),
            });
            merge_gentle(embedded_gentle(), kept, pi, cx);
            let themes = cx.global::<Themes>();
            assert_eq!(themes.active_theme().name, "Rosefall Pink");
        });
    }

    /// Overlapping saves of different keys all persist: each write holds the
    /// settings lock across its read, change and rename.
    #[test]
    fn concurrent_saves_of_different_keys_all_persist() {
        const WRITERS: usize = 8;
        const ROUNDS: usize = 60;
        let dir = scratch("concurrent");
        let path = dir.join("settings.json");
        std::fs::write(&path, r#"{"keep": 1}"#).unwrap();

        let start = std::sync::Arc::new(std::sync::Barrier::new(WRITERS));
        let mut handles = Vec::new();
        for writer in 0..WRITERS {
            let path = path.clone();
            let start = start.clone();
            handles.push(std::thread::spawn(move || -> std::io::Result<()> {
                start.wait();
                for round in 0..ROUNDS {
                    if writer == WRITERS - 1 {
                        let mut fonts = Fonts::default();
                        fonts.set_size(FontSlot::Code, 13. + (round % 5) as f32);
                        write_fonts(&path, &fonts)?;
                    } else {
                        write_key(&path, &format!("key{writer}"), Value::from(round as u64))?;
                    }
                }
                Ok(())
            }));
        }
        for handle in handles {
            handle.join().unwrap().unwrap();
        }

        let value: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(value["keep"], 1);
        for writer in 0..WRITERS - 1 {
            assert_eq!(
                value.get(format!("key{writer}")),
                Some(&Value::from((ROUNDS - 1) as u64)),
                "key{writer}"
            );
        }
        let last_size = 13. + ((ROUNDS - 1) % 5) as f32;
        assert_eq!(read_fonts(&path).size(FontSlot::Code), last_size);

        let mut names: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        names.sort();
        assert_eq!(names, ["settings.json"]);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn fonts_roundtrip_through_one_grouped_write_keeping_other_keys() {
        let dir = scratch("fonts-group");
        let path = dir.join("settings.json");
        std::fs::write(&path, r#"{"theme": "cute", "codeFontSize": 99}"#).unwrap();
        let mut fonts = Fonts::default();
        fonts.set(FontSlot::Code, Some("Fira Code".into()));
        fonts.set_size(FontSlot::Code, 15.);
        fonts.set_size(FontSlot::Terminal, 11.5);
        write_fonts(&path, &fonts).unwrap();
        let value: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(value["theme"], "cute");
        assert_eq!(value["codeFont"], "Fira Code");
        assert_eq!(value["codeFontSize"], 15.0);
        assert_eq!(value["terminalFontSize"], 11.5);
        assert!(value.get("interfaceFontSize").is_none());
        assert!(value.get("interfaceFont").is_none());
        let back = read_fonts(&path);
        assert_eq!(back.size(FontSlot::Code), 15.);
        assert_eq!(back.size(FontSlot::Terminal), 11.5);
        assert_eq!(
            back.get(FontSlot::Code).map(|s| s.as_ref()),
            Some("Fira Code")
        );
        // Back to the defaults removes the keys again.
        write_fonts(&path, &Fonts::default()).unwrap();
        let value: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(value, serde_json::json!({"theme": "cute"}));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn the_interface_has_no_size_of_its_own_and_the_legacy_key_goes_away() {
        let dir = scratch("fonts-interface-size");
        let path = dir.join("settings.json");
        std::fs::write(&path, r#"{"keep": 1, "interfaceFontSize": 20}"#).unwrap();
        let mut fonts = read_fonts(&path);
        assert_eq!(fonts.size(FontSlot::Interface), 16.);
        fonts.set_size(FontSlot::Interface, 20.);
        assert_eq!(fonts.size(FontSlot::Interface), 16.);
        assert_eq!(fonts, Fonts::default());
        write_fonts(&path, &fonts).unwrap();
        let value: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(value, serde_json::json!({"keep": 1}));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn invalid_persisted_sizes_fall_back_to_the_defaults() {
        let dir = scratch("fonts-bad-size");
        let path = dir.join("settings.json");
        std::fs::write(
            &path,
            r#"{"interfaceFontSize": "big", "codeFontSize": -4, "terminalFontSize": 500}"#,
        )
        .unwrap();
        let fonts = read_fonts(&path);
        assert_eq!(fonts.size(FontSlot::Interface), 16.);
        assert_eq!(fonts.size(FontSlot::Code), 13.);
        assert_eq!(fonts.size(FontSlot::Terminal), 13.);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn sizes_are_independent_and_only_the_family_is_inherited() {
        let mut fonts = Fonts::default();
        fonts.set_size(FontSlot::Code, 20.);
        assert_eq!(fonts.size(FontSlot::Interface), 16.);
        assert_eq!(fonts.size(FontSlot::Terminal), 13.);
        fonts.set(FontSlot::Code, Some("Fira Code".into()));
        assert_eq!(
            fonts.terminal_family(),
            Some(&SharedString::from("Fira Code"))
        );
        assert_eq!(fonts.size(FontSlot::Terminal), 13.);
        fonts.set(FontSlot::Terminal, Some("Menlo".into()));
        assert_eq!(fonts.terminal_family(), Some(&SharedString::from("Menlo")));
        // Clamping and NaN.
        fonts.set_size(FontSlot::Code, 400.);
        assert_eq!(fonts.size(FontSlot::Code), 32.);
        fonts.set_size(FontSlot::Code, f32::NAN);
        assert_eq!(fonts.size(FontSlot::Code), 13.);
        // Equal to the default is the same as unset (so drafts compare equal).
        fonts.set_size(FontSlot::Code, 13.);
        assert_eq!(fonts.code_size, Fonts::default().code_size);
    }

    #[test]
    fn fonts_persist_per_slot_and_default_removes_the_key() {
        let dir = scratch("fonts");
        let path = dir.join("settings.json");
        std::fs::write(&path, r#"{"keep": 1, "interfaceScale": 1.25}"#).unwrap();
        for slot in FontSlot::ALL {
            assert_eq!(read_font(&path, slot), None);
        }
        let mut fonts = Fonts::default();
        fonts.set(
            FontSlot::Terminal,
            Some("  JetBrainsMono Nerd Font ".into()),
        );
        fonts.set(FontSlot::Code, Some("Fira Code".into()));
        write_fonts(&path, &fonts).unwrap();
        assert_eq!(
            read_font(&path, FontSlot::Terminal).as_deref(),
            Some("JetBrainsMono Nerd Font")
        );
        assert_eq!(
            read_font(&path, FontSlot::Code).as_deref(),
            Some("Fira Code")
        );
        assert_eq!(read_font(&path, FontSlot::Interface), None);
        let value: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(value["keep"], 1);
        assert_eq!(value["interfaceScale"], 1.25);
        assert_eq!(value["terminalFont"], "JetBrainsMono Nerd Font");
        fonts.set(FontSlot::Code, None);
        fonts.set(FontSlot::Terminal, Some("   ".into()));
        write_fonts(&path, &fonts).unwrap();
        let value: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert!(value.get("codeFont").is_none());
        assert!(value.get("terminalFont").is_none());
        assert_eq!(value["keep"], 1);
        std::fs::write(&path, r#"{"interfaceFont": 7, "codeFont": "  "}"#).unwrap();
        assert_eq!(read_font(&path, FontSlot::Interface), None);
        assert_eq!(read_font(&path, FontSlot::Code), None);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn reads_user_theme_dir_and_pi_setting() {
        let dir = scratch("dir");
        std::fs::create_dir_all(dir.join("themes")).unwrap();
        std::fs::write(
            dir.join("themes").join("b.json"),
            r##"{"name":"Zeta","colors":{"text":"#eeeeee"}}"##,
        )
        .unwrap();
        std::fs::write(
            dir.join("themes").join("a.json"),
            r##"{"name":"Alpha","colors":{"text":"#eeeeee"}}"##,
        )
        .unwrap();
        std::fs::write(dir.join("themes").join("bad.json"), "{").unwrap();
        std::fs::write(dir.join("settings.json"), r#"{"theme":"Zeta"}"#).unwrap();
        let themes = read_theme_dir(&dir.join("themes"), Source::Pi);
        assert_eq!(
            themes.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(),
            ["Alpha", "Zeta"]
        );
        assert_eq!(read_pi_setting(&dir).as_deref(), Some("Zeta"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn app_themes_read_their_backdrop_and_pi_themes_ignore_it() {
        let text = r##"{
            "name": "Petals",
            "vars": {"pink": "#ffc9dd", "bg": "#120a10"},
            "colors": {"accent": "#f4a6c6", "text": "#f7edf2"},
            "background": {"scene": "petals", "sky": ["pink", "#fff", "nope", 7]}
        }"##;
        let theme = parse_pi_theme(text, Source::App, None).unwrap();
        let backdrop = theme.background.unwrap();
        assert_eq!(backdrop.scene.unwrap().name, "petals");
        // Vars and hex resolve, an unknown name is skipped, an index is xterm's.
        assert_eq!(backdrop.sky, [0xffc9dd, 0xffffff, xterm256(7)]);

        // The same file in Pi's folder: Pi's schema has no `background`.
        assert_eq!(
            parse_pi_theme(text, Source::Pi, None).unwrap().background,
            None
        );
    }

    #[test]
    fn app_themes_may_use_claude_desktop_themes_colors() {
        let text = r##"{"id": "koi", "name": "Koi", "bg": "#11332d", "text": "#e4f2ea",
            "accent": "#ef8a4a", "wallpaper": "koi-pond"}"##;
        let theme = parse_pi_theme(text, Source::App, None).unwrap();
        assert_eq!(
            (theme.bg, theme.fg, theme.accent),
            (0x11332d, 0xe4f2ea, 0xef8a4a)
        );
        assert!(!theme.light);
        // An unknown wallpaper is no scene; a built-in one is found by name.
        assert_eq!(theme.background.unwrap().scene.unwrap().name, "koi-pond");
        // Pi themes keep Pi's format only.
        assert_ne!(parse_pi_theme(text, Source::Pi, None).unwrap().bg, 0x11332d);
    }

    #[test]
    fn example_themes_ship_with_a_scene_or_layers_and_yield_to_user_ones() {
        let examples = example_themes();
        assert!(examples.len() >= 10);
        assert!(
            examples
                .iter()
                .all(|t| t.background.as_ref().is_some_and(|b| {
                    b.scene.is_some() || b.layers.as_ref().is_some_and(|l| l.notes.is_empty())
                }))
        );
        // None hides behind (or hides) a popular scheme's name.
        for example in &examples {
            assert!(
                !builtin_themes::<Backdrop>()
                    .iter()
                    .any(|t| same_name(&t.name, &example.name))
            );
        }
        // A shipped picture has no folder beside it: it comes built in.
        let yozakura = examples
            .iter()
            .find(|t| t.name == "Gentle Panda Yozakura")
            .unwrap();
        assert!(yozakura.background.as_ref().unwrap().image.is_some());

        // A user's app theme with an example's name replaces it.
        let mut mine = examples[0].clone();
        mine.background = None;
        let catalog = load_catalog(Vec::new(), vec![mine]);
        let found: Vec<_> = catalog
            .iter()
            .filter(|t| same_name(&t.name, &examples[0].name))
            .collect();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].background, None);
    }
}
