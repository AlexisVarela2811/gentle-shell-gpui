//! Themes as pure data: the Pi theme file format, the color math, the
//! popular terminal schemes, the catalog merge and the selection precedence.
//!
//! The app and the headless server both resolve themes from here. A theme's
//! backdrop (its scene and picture) is the one part that needs the app: its
//! image is a GPUI resource, so [`Theme`] is generic over it and
//! [`parse_pi_theme`] takes a hook that parses the `background` key. The app
//! passes its backdrop parser; the server, which only reads colors, passes
//! nothing (`Theme<()>`).
//!
//! File effects (reading theme folders and settings files) stay at the
//! edges; the rules they apply ([`is_theme_file`], [`chosen_name`],
//! [`pick_default`]) live here.

use std::path::{Path, PathBuf};

use serde_json::Value;

/// The theme used when nothing else is chosen (and the fallback for unknown names).
pub const DEFAULT_THEME: &str = "Gentleman-Cute";

/// Gentle Shell's themes, embedded so a client looks right before (or
/// without) finding the installed `gentle-pi`; the installed files win.
pub const EMBEDDED: &[&str] = &[
    include_str!("../themes/Gentleman-Cute.json"),
    include_str!("../themes/Gentleman-Sexy.json"),
    include_str!("../themes/Gentle.json"),
    include_str!("../themes/Studio.json"),
    include_str!("../themes/Studio-Light.json"),
    include_str!("../themes/Clay.json"),
    include_str!("../themes/Clay-Light.json"),
];

/// The extension of a shared theme: one JSON file with its scene and image inside.
pub const SHARE_EXTENSION: &str = "gentletheme";

/// The example themes the app ships (its `theme-examples`), embedded so
/// every client's catalog holds them; the user's or the agent's own app
/// themes of the same name replace them.
pub const EXAMPLES: &[&str] = &[
    include_str!("../themes/examples/boreal.json"),
    include_str!("../themes/examples/deep-field.json"),
    include_str!("../themes/examples/rainy-window.json"),
    include_str!("../themes/examples/hanami.json"),
    include_str!("../themes/examples/aurora.json"),
    include_str!("../themes/examples/petals.json"),
    include_str!("../themes/examples/moonlit.json"),
    include_str!("../themes/examples/koi-pond.json"),
    include_str!("../themes/examples/sakura-dusk.json"),
    include_str!("../themes/examples/neon-rain.json"),
    include_str!("../themes/examples/jellyfish.json"),
    include_str!("../themes/examples/lantern-night.json"),
    include_str!("../themes/examples/fireflies.json"),
    include_str!("../themes/examples/snow-cabin.json"),
    include_str!("../themes/examples/star-voyage.json"),
    include_str!("../themes/examples/honu-lagoon.json"),
    include_str!("../themes/examples/cloud-drift.json"),
    include_str!("../themes/examples/rosefall.json"),
    include_str!("../themes/examples/rosefall-pink.json"),
    include_str!("../themes/examples/heavy-rain-forest.json"),
    include_str!("../themes/examples/tube-amp.json"),
    include_str!("../themes/examples/context-rain.json"),
    include_str!("../themes/examples/egdev-pulso.json"),
    include_str!("../themes/examples/panda.json"),
    include_str!("../themes/examples/gentle-panda.json"),
    include_str!("../themes/examples/gentle-panda-yozakura.json"),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// `<gentle-pi>/themes/`.
    Gentle,
    /// `<agent dir>/themes/`.
    Pi,
    /// The app's own themes: `<data dir>/gentle-shell-gpui/themes/` and the
    /// examples it ships. They may carry a backdrop (`background`), which
    /// Pi's strict theme schema would reject, so they don't live in Pi's folder.
    App,
    /// Popular terminal schemes shipped with the app.
    Builtin,
}

/// One theme, as opaque `0xRRGGBB` colors. UI roles are resolved from it by
/// the app's `ui::Palette::new`; the terminal reads `ansi`, `fg`, `bg`,
/// `cursor`. `Background` is the app's parsed backdrop; color-only consumers
/// (the server) use the default `()`.
#[derive(Debug, Clone, PartialEq)]
pub struct Theme<Background = ()> {
    pub name: String,
    pub source: Source,
    pub light: bool,
    /// True black that stays opaque at any transparency, so an OLED panel
    /// turns those pixels off (`ui::Palette::new` keeps every large surface black).
    pub oled: bool,
    /// Opaque surfaces at any transparency, in the theme's own colors:
    /// the theme file sets `"solid": true` (`ui::Palette::new` keeps every
    /// glass role alpha 1.0, like OLED's layers but not black).
    pub solid: bool,
    pub bg: u32,
    pub fg: u32,
    pub muted: u32,
    pub faint: u32,
    pub accent: u32,
    pub accent_active: u32,
    /// User messages, selected rows.
    pub raised: u32,
    /// The strong border.
    pub border: u32,
    /// Tool titles, headings.
    pub heading: u32,
    pub info: u32,
    pub success: u32,
    pub danger: u32,
    pub warning: u32,
    pub cursor: u32,
    pub selection: u32,
    /// Normal 0–7, bright 8–15.
    pub ansi: [u32; 16],
    /// Drawn behind the panes (app themes only).
    pub background: Option<Background>,
    /// The file the theme was read from, when it has one.
    pub file: Option<PathBuf>,
}

// ── Color math ─────────────────────────────────────────────────────────────

/// Linear blend of two `0xRRGGBB` colors: `t = 0` is `a`, `t = 1` is `b`.
pub fn mix(a: u32, b: u32, t: f32) -> u32 {
    let channel = |shift: u32| {
        let x = ((a >> shift) & 0xff) as f32;
        let y = ((b >> shift) & 0xff) as f32;
        ((x + (y - x) * t).round().clamp(0., 255.) as u32) << shift
    };
    channel(16) | channel(8) | channel(0)
}

/// Relative luminance (0 black … 1 white), good enough to tell light from dark.
fn luminance(c: u32) -> f32 {
    let r = ((c >> 16) & 0xff) as f32 / 255.;
    let g = ((c >> 8) & 0xff) as f32 / 255.;
    let b = (c & 0xff) as f32 / 255.;
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

/// xterm's default 256-color table (Pi themes may name colors by index).
pub fn xterm256(index: u8) -> u32 {
    const BASE: [u32; 16] = [
        0x000000, 0xcd0000, 0x00cd00, 0xcdcd00, 0x0000ee, 0xcd00cd, 0x00cdcd, 0xe5e5e5, 0x7f7f7f,
        0xff0000, 0x00ff00, 0xffff00, 0x5c5cff, 0xff00ff, 0x00ffff, 0xffffff,
    ];
    match index {
        0..=15 => BASE[index as usize],
        16..=231 => {
            let i = index - 16;
            let level = |v: u8| if v == 0 { 0 } else { 55 + v as u32 * 40 };
            (level(i / 36) << 16) | (level((i / 6) % 6) << 8) | level(i % 6)
        }
        232..=255 => {
            let v = 8 + (index - 232) as u32 * 10;
            (v << 16) | (v << 8) | v
        }
    }
}

fn parse_hex(text: &str) -> Option<u32> {
    let hex = text.strip_prefix('#')?;
    match hex.len() {
        6 => u32::from_str_radix(hex, 16).ok(),
        3 => {
            let v = u32::from_str_radix(hex, 16).ok()?;
            let (r, g, b) = ((v >> 8) & 0xf, (v >> 4) & 0xf, v & 0xf);
            Some(((r * 0x11) << 16) | ((g * 0x11) << 8) | (b * 0x11))
        }
        _ => None,
    }
}

/// Every `#rrggbb` in `text`, in order (a CSS gradient's stops, say).
pub fn hex_colors(text: &str) -> Vec<u32> {
    let bytes = text.as_bytes();
    let mut colors = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'#'
            && bytes.len() >= i + 7
            && bytes[i + 1..i + 7].iter().all(u8::is_ascii_hexdigit)
            && !bytes.get(i + 7).is_some_and(u8::is_ascii_hexdigit)
        {
            colors.extend(u32::from_str_radix(&text[i + 1..i + 7], 16).ok());
            i += 7;
        } else {
            i += 1;
        }
    }
    colors
}

// ── Pi theme files ─────────────────────────────────────────────────────────

/// Pi's theme format (`theme-schema.json`): `vars` of hex colors or 256-color
/// indices, and `colors` whose values are a hex color, an index, a var name, or
/// `""` (terminal default). Terminal colors are not part of the format, so the
/// ANSI table comes from ANSI-named vars when present, else from the roles.
///
/// App themes may also be in claude-desktop-themes' shape (`bg`, `text` and
/// `accent` at the top) and carry a backdrop; `file` is where the theme was
/// read from, whose folder holds the backdrop's files. `background` parses
/// that backdrop: it receives the file's JSON, the file's folder and a
/// resolver that reads a color as the theme does (hex, index or var name).
/// Only app themes call it; the rest have no backdrop.
pub fn parse_pi_theme<Background>(
    text: &str,
    source: Source,
    file: Option<&Path>,
    background: impl FnOnce(&Value, Option<&Path>, &dyn Fn(&Value) -> Option<u32>) -> Option<Background>,
) -> Option<Theme<Background>> {
    let value: Value = serde_json::from_str(text).ok()?;
    let name = value.get("name")?.as_str()?.trim();
    if name.is_empty() {
        return None;
    }
    let vars = value.get("vars").cloned().unwrap_or(Value::Null);
    let colors = value.get("colors").cloned().unwrap_or(Value::Null);
    let export = value.get("export").cloned().unwrap_or(Value::Null);

    fn resolve(value: &Value, vars: &Value, depth: u8) -> Option<u32> {
        match value {
            Value::Number(n) => n.as_u64().filter(|i| *i < 256).map(|i| xterm256(i as u8)),
            Value::String(s) if s.starts_with('#') => parse_hex(s),
            Value::String(s) if !s.is_empty() && depth < 8 => {
                resolve(vars.get(s.as_str())?, vars, depth + 1)
            }
            _ => None,
        }
    }
    let color = |key: &str| colors.get(key).and_then(|v| resolve(v, &vars, 0));
    let var = |key: &str| vars.get(key).and_then(|v| resolve(v, &vars, 0));
    let top = |key: &str| {
        (source == Source::App)
            .then(|| value.get(key).and_then(|v| resolve(v, &vars, 0)))
            .flatten()
    };

    let fg_guess = color("text").or_else(|| top("text"));
    let bg = export
        .get("pageBg")
        .and_then(|v| resolve(v, &vars, 0))
        .or_else(|| var("bg"))
        .or_else(|| top("bg"));
    let light = match (bg, fg_guess) {
        (Some(bg), _) => luminance(bg) > 0.5,
        (None, Some(fg)) => luminance(fg) < 0.5,
        (None, None) => false,
    };
    let bg = bg.unwrap_or(if light { 0xffffff } else { 0x0e0e11 });
    let fg = fg_guess.unwrap_or(if light { 0x1f2328 } else { 0xe6e6e6 });
    let muted = color("muted").unwrap_or_else(|| mix(fg, bg, 0.35));
    let faint = color("dim").unwrap_or_else(|| mix(fg, bg, 0.55));
    let accent = color("accent").or_else(|| top("accent")).unwrap_or(fg);
    let accent_active = color("borderAccent")
        .filter(|c| *c != accent)
        .unwrap_or_else(|| mix(accent, fg, 0.3));
    let success = color("success").unwrap_or(0x8ccf7e);
    let danger = color("error").unwrap_or(0xe06c75);
    let warning = color("warning").unwrap_or(0xe5c07b);
    let keyword = color("syntaxKeyword").unwrap_or(accent);
    let operator = color("syntaxOperator").unwrap_or(muted);

    let mut ansi = derived_ansi(
        light,
        bg,
        fg,
        faint,
        danger,
        success,
        warning,
        color("syntaxFunction").unwrap_or(accent),
        keyword,
        operator,
    );
    const ANSI_VARS: [&str; 8] = [
        "black", "red", "green", "yellow", "blue", "magenta", "cyan", "white",
    ];
    for (i, base) in ANSI_VARS.iter().enumerate() {
        if let Some(c) = var(base) {
            ansi[i] = c;
        }
        let capitalized = format!("{}{}", base[..1].to_uppercase(), &base[1..]);
        if let Some(c) = var(&format!("bright{capitalized}")) {
            ansi[i + 8] = c;
        }
    }
    if let Some(c) = var("purple") {
        ansi[5] = c;
    }
    if let Some(table) = gentle_ansi(name) {
        ansi = table;
    }
    let info = var("blue").unwrap_or_else(|| color("syntaxFunction").unwrap_or(ansi[4]));

    // Only the app's themes may have one: Pi's schema rejects the key.
    let resolve_color = |v: &Value| resolve(v, &vars, 0);
    let background = (source == Source::App)
        .then(|| background(&value, file.and_then(Path::parent), &resolve_color))
        .flatten();

    Some(Theme {
        name: name.to_string(),
        source,
        light,
        oled: false,
        solid: value.get("solid").and_then(Value::as_bool).unwrap_or(false),
        bg,
        fg,
        muted,
        faint,
        accent,
        accent_active,
        raised: color("userMessageBg").unwrap_or_else(|| mix(bg, accent, 0.14)),
        border: color("border").unwrap_or_else(|| mix(bg, fg, 0.25)),
        heading: color("toolTitle")
            .or_else(|| color("mdHeading"))
            .unwrap_or(warning),
        info,
        success,
        danger,
        warning,
        cursor: accent_active,
        selection: color("selectedBg").unwrap_or_else(|| mix(bg, accent, 0.25)),
        ansi,
        background,
        file: file.map(Path::to_path_buf),
    })
}

/// A 16-color table from a theme's roles.
#[allow(clippy::too_many_arguments)]
fn derived_ansi(
    light: bool,
    bg: u32,
    fg: u32,
    faint: u32,
    red: u32,
    green: u32,
    yellow: u32,
    blue: u32,
    magenta: u32,
    cyan: u32,
) -> [u32; 16] {
    let (black, white) = if light {
        (mix(fg, bg, 0.1), mix(bg, fg, 0.25))
    } else {
        (mix(bg, fg, 0.12), mix(fg, bg, 0.05))
    };
    let bright = |c: u32| {
        if light {
            mix(c, 0x000000, 0.15)
        } else {
            mix(c, 0xffffff, 0.25)
        }
    };
    [
        black,
        red,
        green,
        yellow,
        blue,
        magenta,
        cyan,
        white,
        faint,
        bright(red),
        bright(green),
        bright(yellow),
        bright(blue),
        bright(magenta),
        bright(cyan),
        if light { fg } else { 0xffffff },
    ]
}

/// Hand-tuned terminal tables for Gentle Shell's own themes.
fn gentle_ansi(name: &str) -> Option<[u32; 16]> {
    Some(match name {
        "Gentleman-Cute" => [
            0x1b1219, 0xff718f, 0xb4e7c7, 0xf2b86d, 0xa9c7ee, 0xf095c8, 0xc4daf6, 0xf6eff3,
            0x76616b, 0xff94ab, 0xc9f0d7, 0xe0c27a, 0xc0d6f3, 0xffb1dd, 0xd8e7fa, 0xffffff,
        ],
        "Gentleman-Sexy" => [
            0x1b1219, 0xff718f, 0xb4e7c7, 0xf2b86d, 0xa9c7ee, 0xf43888, 0xc4daf6, 0xf6eff3,
            0x76616b, 0xff94ab, 0xc9f0d7, 0xe0c27a, 0xc49bff, 0xff4f9a, 0xd8e7fa, 0xffffff,
        ],
        "Gentle" => [
            0x161d2e, 0xcb7c94, 0xb7cc85, 0xdeba87, 0x7fb4ca, 0xc99ad6, 0xa3b5d6, 0xf3f6f9,
            0x8394a3, 0xe0a3b5, 0xd1e8a9, 0xe0c15a, 0x8fb8dd, 0xb99bf2, 0xc3d1e8, 0xffffff,
        ],
        "Studio" => [
            0x25252a, 0xe07a74, 0x7fb08a, 0xd6b46a, 0x7c9cbf, 0xa58abf, 0x7fb0a8, 0xc8c8cc,
            0x55555c, 0xeb928c, 0x98c5a2, 0xe2c68b, 0x9db7d5, 0xbda6d4, 0x9cc7bf, 0xececec,
        ],
        "Studio Light" => [
            0x3a3a3f, 0xb3423a, 0x3f7d4f, 0x9a6b12, 0x3f6a9a, 0x8f6a9e, 0x3f7d8a, 0x9a9aa0,
            0x8e8e93, 0xcc5f57, 0x599a68, 0xb3872f, 0x2f5580, 0x7a5588, 0x2f6572, 0x1f1f1f,
        ],
        "Clay" => [
            0x333230, 0xe0786b, 0x8fb37f, 0xd9b26a, 0x9fb3c8, 0xd8a0b4, 0xa8c8bd, 0xece9e1,
            0x75726b, 0xeb968a, 0xa8c79a, 0xe4c68f, 0xbcccd9, 0xe2b6c6, 0xc2dcd0, 0xf5f2ea,
        ],
        "Clay Light" => [
            0x3e3d39, 0xb0413a, 0x4f7a43, 0x94661a, 0x4a6d8c, 0xa15c74, 0x3f7d78, 0x7d7870,
            0x9a958b, 0xc9544c, 0x64945a, 0xb08124, 0x6a8aa6, 0xb8748c, 0x54938d, 0x2b2a27,
        ],
        _ => return None,
    })
}

/// Whether `path` is a theme file of `source`: `*.json`, and for the app's
/// own folder shared `*.gentletheme` files too.
pub fn is_theme_file(path: &Path, source: Source) -> bool {
    path.extension()
        .is_some_and(|x| x == "json" || (source == Source::App && x == SHARE_EXTENSION))
}

/// The `theme` choice in a settings file's JSON: trimmed, and only when it
/// names something.
pub fn chosen_name(settings: &Value) -> Option<String> {
    let name = settings.get("theme")?.as_str()?.trim();
    (!name.is_empty()).then(|| name.to_string())
}

// ── Popular schemes ────────────────────────────────────────────────────────

struct Scheme {
    name: &'static str,
    light: bool,
    bg: u32,
    fg: u32,
    cursor: u32,
    selection: u32,
    accent: u32,
    ansi: [u32; 16],
}

#[rustfmt::skip]
const SCHEMES: &[Scheme] = &[
    Scheme { name: "Dracula", light: false, bg: 0x282a36, fg: 0xf8f8f2, cursor: 0xf8f8f2, selection: 0x44475a, accent: 0xbd93f9,
        ansi: [0x21222c, 0xff5555, 0x50fa7b, 0xf1fa8c, 0xbd93f9, 0xff79c6, 0x8be9fd, 0xf8f8f2,
               0x6272a4, 0xff6e6e, 0x69ff94, 0xffffa5, 0xd6acff, 0xff92df, 0xa4ffff, 0xffffff] },
    Scheme { name: "Nord", light: false, bg: 0x2e3440, fg: 0xd8dee9, cursor: 0xd8dee9, selection: 0x434c5e, accent: 0x88c0d0,
        ansi: [0x3b4252, 0xbf616a, 0xa3be8c, 0xebcb8b, 0x81a1c1, 0xb48ead, 0x88c0d0, 0xe5e9f0,
               0x4c566a, 0xbf616a, 0xa3be8c, 0xebcb8b, 0x81a1c1, 0xb48ead, 0x8fbcbb, 0xeceff4] },
    Scheme { name: "Tokyo Night", light: false, bg: 0x1a1b26, fg: 0xc0caf5, cursor: 0xc0caf5, selection: 0x283457, accent: 0x7aa2f7,
        ansi: [0x15161e, 0xf7768e, 0x9ece6a, 0xe0af68, 0x7aa2f7, 0xbb9af7, 0x7dcfff, 0xa9b1d6,
               0x414868, 0xf7768e, 0x9ece6a, 0xe0af68, 0x7aa2f7, 0xbb9af7, 0x7dcfff, 0xc0caf5] },
    Scheme { name: "Catppuccin Mocha", light: false, bg: 0x1e1e2e, fg: 0xcdd6f4, cursor: 0xf5e0dc, selection: 0x585b70, accent: 0xcba6f7,
        ansi: [0x45475a, 0xf38ba8, 0xa6e3a1, 0xf9e2af, 0x89b4fa, 0xf5c2e7, 0x94e2d5, 0xbac2de,
               0x585b70, 0xf38ba8, 0xa6e3a1, 0xf9e2af, 0x89b4fa, 0xf5c2e7, 0x94e2d5, 0xa6adc8] },
    Scheme { name: "Catppuccin Macchiato", light: false, bg: 0x24273a, fg: 0xcad3f5, cursor: 0xf4dbd6, selection: 0x5b6078, accent: 0xc6a0f6,
        ansi: [0x494d64, 0xed8796, 0xa6da95, 0xeed49f, 0x8aadf4, 0xf5bde6, 0x8bd5ca, 0xb8c0e0,
               0x5b6078, 0xed8796, 0xa6da95, 0xeed49f, 0x8aadf4, 0xf5bde6, 0x8bd5ca, 0xa5adcb] },
    Scheme { name: "Gruvbox Dark", light: false, bg: 0x282828, fg: 0xebdbb2, cursor: 0xebdbb2, selection: 0x504945, accent: 0xfe8019,
        ansi: [0x282828, 0xcc241d, 0x98971a, 0xd79921, 0x458588, 0xb16286, 0x689d6a, 0xa89984,
               0x928374, 0xfb4934, 0xb8bb26, 0xfabd2f, 0x83a598, 0xd3869b, 0x8ec07c, 0xebdbb2] },
    Scheme { name: "One Dark", light: false, bg: 0x282c34, fg: 0xabb2bf, cursor: 0x528bff, selection: 0x3e4451, accent: 0x61afef,
        ansi: [0x282c34, 0xe06c75, 0x98c379, 0xe5c07b, 0x61afef, 0xc678dd, 0x56b6c2, 0xabb2bf,
               0x5c6370, 0xe06c75, 0x98c379, 0xe5c07b, 0x61afef, 0xc678dd, 0x56b6c2, 0xffffff] },
    Scheme { name: "Solarized Dark", light: false, bg: 0x002b36, fg: 0x839496, cursor: 0x93a1a1, selection: 0x073642, accent: 0x268bd2,
        ansi: [0x073642, 0xdc322f, 0x859900, 0xb58900, 0x268bd2, 0xd33682, 0x2aa198, 0xeee8d5,
               0x586e75, 0xcb4b16, 0x586e75, 0x657b83, 0x839496, 0x6c71c4, 0x93a1a1, 0xfdf6e3] },
    Scheme { name: "Rosé Pine", light: false, bg: 0x191724, fg: 0xe0def4, cursor: 0xebbcba, selection: 0x403d52, accent: 0xc4a7e7,
        ansi: [0x26233a, 0xeb6f92, 0x31748f, 0xf6c177, 0x9ccfd8, 0xc4a7e7, 0xebbcba, 0xe0def4,
               0x6e6a86, 0xeb6f92, 0x31748f, 0xf6c177, 0x9ccfd8, 0xc4a7e7, 0xebbcba, 0xe0def4] },
    Scheme { name: "Kanagawa", light: false, bg: 0x1f1f28, fg: 0xdcd7ba, cursor: 0xc8c093, selection: 0x2d4f67, accent: 0x7e9cd8,
        ansi: [0x090618, 0xc34043, 0x76946a, 0xc0a36e, 0x7e9cd8, 0x957fb8, 0x6a9589, 0xc8c093,
               0x727169, 0xe82424, 0x98bb6c, 0xe6c384, 0x7fb4ca, 0x938aa9, 0x7aa89f, 0xdcd7ba] },
    Scheme { name: "Everforest", light: false, bg: 0x2d353b, fg: 0xd3c6aa, cursor: 0xd3c6aa, selection: 0x543a48, accent: 0xa7c080,
        ansi: [0x475258, 0xe67e80, 0xa7c080, 0xdbbc7f, 0x7fbbb3, 0xd699b6, 0x83c092, 0xd3c6aa,
               0x859289, 0xe67e80, 0xa7c080, 0xdbbc7f, 0x7fbbb3, 0xd699b6, 0x83c092, 0xe4e1cd] },
    Scheme { name: "Monokai", light: false, bg: 0x272822, fg: 0xf8f8f2, cursor: 0xf8f8f0, selection: 0x49483e, accent: 0x66d9ef,
        ansi: [0x272822, 0xf92672, 0xa6e22e, 0xf4bf75, 0x66d9ef, 0xae81ff, 0xa1efe4, 0xf8f8f2,
               0x75715e, 0xf92672, 0xa6e22e, 0xf4bf75, 0x66d9ef, 0xae81ff, 0xa1efe4, 0xf8f8f5] },
    Scheme { name: "Ayu Dark", light: false, bg: 0x0b0e14, fg: 0xbfbdb6, cursor: 0xe6b450, selection: 0x273747, accent: 0xe6b450,
        ansi: [0x01060e, 0xea6c73, 0x7fd962, 0xf9af4f, 0x53bdfa, 0xcda1fa, 0x90e1c6, 0xc7c7c7,
               0x686868, 0xf07178, 0xaad94c, 0xffb454, 0x59c2ff, 0xd2a6ff, 0x95e6cb, 0xffffff] },
    Scheme { name: "Night Owl", light: false, bg: 0x011627, fg: 0xd6deeb, cursor: 0x80a4c2, selection: 0x1d3b53, accent: 0x82aaff,
        ansi: [0x011627, 0xef5350, 0x22da6e, 0xaddb67, 0x82aaff, 0xc792ea, 0x21c7a8, 0xffffff,
               0x575656, 0xef5350, 0x22da6e, 0xffeb95, 0x82aaff, 0xc792ea, 0x7fdbca, 0xffffff] },
    Scheme { name: "GitHub Dark", light: false, bg: 0x0d1117, fg: 0xe6edf3, cursor: 0x2f81f7, selection: 0x264f78, accent: 0x58a6ff,
        ansi: [0x484f58, 0xff7b72, 0x3fb950, 0xd29922, 0x58a6ff, 0xbc8cff, 0x39c5cf, 0xb1bac4,
               0x6e7681, 0xffa198, 0x56d364, 0xe3b341, 0x79c0ff, 0xd2a8ff, 0x56d4dd, 0xffffff] },
    Scheme { name: "Material", light: false, bg: 0x263238, fg: 0xeeffff, cursor: 0xffcc00, selection: 0x37474f, accent: 0x80cbc4,
        ansi: [0x37474f, 0xff5370, 0xc3e88d, 0xffcb6b, 0x82aaff, 0xc792ea, 0x89ddff, 0xeeffff,
               0x546e7a, 0xff5370, 0xc3e88d, 0xffcb6b, 0x82aaff, 0xc792ea, 0x89ddff, 0xffffff] },
    Scheme { name: "Synthwave '84", light: false, bg: 0x262335, fg: 0xf0eff1, cursor: 0x72f1b8, selection: 0x463465, accent: 0xff7edb,
        ansi: [0x34294f, 0xfe4450, 0x72f1b8, 0xfede5d, 0x03edf9, 0xff7edb, 0x03edf9, 0xf0eff1,
               0x614d85, 0xfe4450, 0x72f1b8, 0xf97e72, 0x03edf9, 0xff7edb, 0x03edf9, 0xffffff] },
    Scheme { name: "GitHub Light", light: true, bg: 0xffffff, fg: 0x1f2328, cursor: 0x0969da, selection: 0xb6e3ff, accent: 0x0969da,
        ansi: [0x24292f, 0xcf222e, 0x116329, 0x4d2d00, 0x0969da, 0x8250df, 0x1b7c83, 0x6e7781,
               0x57606a, 0xa40e26, 0x1a7f37, 0x633c01, 0x218bff, 0xa475f9, 0x3192aa, 0x8c959f] },
    Scheme { name: "Catppuccin Latte", light: true, bg: 0xeff1f5, fg: 0x4c4f69, cursor: 0xdc8a78, selection: 0xacb0be, accent: 0x8839ef,
        ansi: [0x5c5f77, 0xd20f39, 0x40a02b, 0xdf8e1d, 0x1e66f5, 0xea76cb, 0x179299, 0xacb0be,
               0x6c6f85, 0xd20f39, 0x40a02b, 0xdf8e1d, 0x1e66f5, 0xea76cb, 0x179299, 0xbcc0cc] },
];

fn from_scheme<Background>(s: &Scheme) -> Theme<Background> {
    let a = s.ansi;
    Theme {
        name: s.name.to_string(),
        source: Source::Builtin,
        light: s.light,
        oled: false,
        solid: false,
        bg: s.bg,
        fg: s.fg,
        muted: mix(s.fg, s.bg, 0.35),
        faint: mix(s.fg, s.bg, 0.55),
        accent: s.accent,
        accent_active: mix(s.accent, s.fg, 0.3),
        raised: mix(s.bg, s.accent, if s.light { 0.1 } else { 0.14 }),
        border: mix(s.bg, s.fg, 0.25),
        heading: a[3],
        info: a[4],
        success: a[2],
        danger: a[1],
        warning: mix(a[3], a[1], 0.4),
        cursor: s.cursor,
        selection: s.selection,
        ansi: a,
        background: None,
        file: None,
    }
}

/// OLED Black: Gentleman-Cute's rose on true black. Large surfaces are
/// `#000000` (pixels off), text is a soft pearl rather than pure white
/// (less glare and burn-in), and the accents are the brand's, unchanged.
pub const OLED_THEME: &str = "OLED Black";

fn oled_black<Background>() -> Theme<Background> {
    #[rustfmt::skip]
    let ansi = [
        0x1c171a, 0xff718f, 0xb4e7c7, 0xf2b86d, 0xa9c7ee, 0xf095c8, 0x9cd7d1, 0xd2cbd0,
        0x5c5058, 0xff8fa6, 0xc8f0d6, 0xf7cb8f, 0xc4daf6, 0xffb1dd, 0xb8e6e1, 0xf0e9ed,
    ];
    Theme {
        name: OLED_THEME.to_string(),
        source: Source::Builtin,
        light: false,
        oled: true,
        solid: false,
        bg: 0x000000,
        fg: 0xdcd4d9,
        muted: 0x958590,
        faint: 0x62555d,
        accent: 0xf095c8,
        accent_active: 0xffb1dd,
        raised: 0x1a0d15,
        border: 0x3a2230,
        heading: 0xe0c27a,
        info: 0xa9c7ee,
        success: 0xb4e7c7,
        danger: 0xff718f,
        warning: 0xf2b86d,
        cursor: 0xf095c8,
        selection: 0x28121e,
        ansi,
        background: None,
        file: None,
    }
}

/// OLED Black first, then the popular schemes.
pub fn builtin_themes<Background>() -> Vec<Theme<Background>> {
    std::iter::once(oled_black())
        .chain(SCHEMES.iter().map(from_scheme))
        .collect()
}

// ── Catalog and selection ──────────────────────────────────────────────────

/// The embedded Gentle themes, parsed without a backdrop (they have none).
pub fn embedded_gentle<Background>() -> Vec<Theme<Background>> {
    EMBEDDED
        .iter()
        .map(|text| {
            parse_pi_theme(text, Source::Gentle, None, |_, _, _| None)
                .expect("embedded Gentle theme parses")
        })
        .collect()
}

/// The example app themes ([`EXAMPLES`]), each parsed with `background` as
/// the backdrop hook (`parse_pi_theme` takes it by value, so a fresh
/// closure per call) — the app passes its backdrop parser, the rest none.
pub fn example_themes<Background>(
    background: impl Fn(&Value, Option<&Path>, &dyn Fn(&Value) -> Option<u32>) -> Option<Background>,
) -> Vec<Theme<Background>> {
    EXAMPLES
        .iter()
        .map(|text| {
            parse_pi_theme(text, Source::App, None, |v, d, r| background(v, d, r))
                .expect("example theme parses")
        })
        .collect()
}

/// Merge a catalog: `base` first (the embedded Gentle themes), the installed
/// `gentle` files replacing them by name (or appending), then `rest` (the
/// user's themes, the app's examples and the popular schemes, in that order)
/// where the first name wins. Names are unique, compared without case.
pub fn catalog<Background>(
    base: Vec<Theme<Background>>,
    gentle: Vec<Theme<Background>>,
    rest: Vec<Theme<Background>>,
) -> Vec<Theme<Background>> {
    let mut catalog = base;
    for theme in gentle {
        match catalog.iter_mut().find(|t| same_name(&t.name, &theme.name)) {
            Some(slot) => *slot = theme,
            None => catalog.push(theme),
        }
    }
    for theme in rest {
        if !catalog.iter().any(|t| same_name(&t.name, &theme.name)) {
            catalog.push(theme);
        }
    }
    catalog
}

pub fn same_name(a: &str, b: &str) -> bool {
    a.trim().eq_ignore_ascii_case(b.trim())
}

/// Persisted choice, then Pi's `settings.json` `theme`, then Gentleman-Cute;
/// a name the catalog doesn't have falls through to the next.
pub fn pick_default<Background>(
    catalog: &[Theme<Background>],
    persisted: Option<&str>,
    pi: Option<&str>,
) -> usize {
    [persisted, pi, Some(DEFAULT_THEME)]
        .into_iter()
        .flatten()
        .find_map(|name| catalog.iter().position(|t| same_name(&t.name, name)))
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A color-only parse, as the server does.
    fn parse(text: &str, source: Source) -> Option<Theme> {
        parse_pi_theme(text, source, None, |_, _, _| None)
    }

    #[test]
    fn hex_colors_are_the_whole_six_digit_ones_in_order() {
        let css = "linear-gradient(#1A2a5e, red, #fff, #12345678, #090f24 60%) é#0d1530";
        assert_eq!(hex_colors(css), [0x1a2a5e, 0x090f24, 0x0d1530]);
        assert!(hex_colors("#12345").is_empty());
    }

    #[test]
    fn example_themes_yield_color_only_themes_without_a_backdrop_hook() {
        let examples: Vec<Theme> = example_themes(|_, _, _| None);
        assert_eq!(examples.len(), 26);
        assert!(examples.iter().all(|t| t.background.is_none()));
        assert!(examples.iter().all(|t| !t.name.trim().is_empty()));
        let aurora = examples.iter().find(|t| t.name == "Aurora").unwrap();
        assert_eq!(aurora.bg, 0x070a14);
    }

    #[test]
    fn parses_gentle_theme_json() {
        let cute = parse(EMBEDDED[0], Source::Gentle).unwrap();
        assert_eq!(cute.name, "Gentleman-Cute");
        assert!(!cute.light);
        assert!(!cute.solid);
        assert_eq!(cute.bg, 0x060407);
        assert_eq!(cute.fg, 0xf6eff3);
        assert_eq!(cute.muted, 0xa78e9b);
        assert_eq!(cute.faint, 0x76616b);
        assert_eq!(cute.accent, 0xf095c8);
        assert_eq!(cute.accent_active, 0xffb1dd);
        assert_eq!(cute.raised, 0x2a1523);
        assert_eq!(cute.border, 0x563040);
        assert_eq!(cute.heading, 0xe0c27a);
        assert_eq!(cute.info, 0xa9c7ee);
        assert_eq!(cute.success, 0xb4e7c7);
        assert_eq!(cute.danger, 0xff718f);
        assert_eq!(cute.warning, 0xf2b86d);
        assert_eq!(cute.ansi[1], 0xff718f);

        // Gentle: accent is a var reference; ANSI vars feed the info color.
        let gentle = parse(EMBEDDED[2], Source::Gentle).unwrap();
        assert_eq!(gentle.name, "Gentle");
        assert_eq!(gentle.accent, 0x7fb4ca);
        assert_eq!(gentle.info, 0x7fb4ca);
        assert_eq!(gentle.bg, 0x06080f);
    }

    #[test]
    fn parses_the_studio_themes() {
        let studio = parse(EMBEDDED[3], Source::Gentle).unwrap();
        assert_eq!(studio.name, "Studio");
        assert!(studio.solid);
        assert!(!studio.light);
        assert_eq!(studio.bg, 0x1b1b1d);
        assert_eq!(studio.fg, 0xececec);
        assert_eq!(studio.muted, 0xa1a1a6);
        assert_eq!(studio.faint, 0x6e6e73);
        assert_eq!(studio.accent, 0x7c9cbf);
        assert_eq!(studio.accent_active, 0x9db7d5);
        assert_eq!(studio.raised, 0x2a2a2e);
        assert_eq!(studio.border, 0x3a3a3f);
        assert_eq!(studio.heading, 0xe6e1d6);
        assert_eq!(studio.success, 0x7fb08a);
        assert_eq!(studio.warning, 0xd6b46a);
        assert_eq!(studio.danger, 0xe07a74);
        assert_eq!(studio.selection, 0x34404d);
        assert_eq!(studio.info, 0x9db7d5);

        let light = parse(EMBEDDED[4], Source::Gentle).unwrap();
        assert_eq!(light.name, "Studio Light");
        assert!(light.solid);
        assert!(light.light);
        assert_eq!(light.bg, 0xf7f6f3);
        assert_eq!(light.fg, 0x1f1f1f);
        assert_eq!(light.muted, 0x5f5f63);
        assert_eq!(light.faint, 0x8e8e93);
        assert_eq!(light.accent, 0x3f6a9a);
        assert_eq!(light.accent_active, 0x2f5580);
        assert_eq!(light.raised, 0xebe9e4);
        assert_eq!(light.border, 0xd6d3cc);
        assert_eq!(light.heading, 0x2b2b2b);
        assert_eq!(light.success, 0x3f7d4f);
        assert_eq!(light.warning, 0x9a6b12);
        assert_eq!(light.danger, 0xb3423a);
        assert_eq!(light.selection, 0xcdd9e6);
        assert_eq!(light.info, 0x3f6a9a);

        // Both show under "Gentle Shell" exactly once, under their own names.
        let catalog: Vec<Theme> = catalog(embedded_gentle(), Vec::new(), builtin_themes());
        for name in ["Studio", "Studio Light"] {
            assert_eq!(
                catalog.iter().filter(|t| t.name == name).count(),
                1,
                "{name} should appear once"
            );
        }
        assert_eq!(
            parse(EMBEDDED[3], Source::Gentle).unwrap().ansi,
            gentle_ansi("Studio").unwrap()
        );
        assert_eq!(
            parse(EMBEDDED[4], Source::Gentle).unwrap().ansi,
            gentle_ansi("Studio Light").unwrap()
        );
    }

    #[test]
    fn parses_the_clay_themes() {
        let clay = parse(EMBEDDED[5], Source::Gentle).unwrap();
        assert_eq!(clay.name, "Clay");
        assert!(clay.solid);
        assert!(!clay.light);
        assert_eq!(clay.bg, 0x262624);
        assert_eq!(clay.fg, 0xece9e1);
        assert_eq!(clay.muted, 0xa8a49b);
        assert_eq!(clay.faint, 0x75726b);
        assert_eq!(clay.accent, 0xd4825f);
        assert_eq!(clay.accent_active, 0xe39a79);
        assert_eq!(clay.raised, 0x30302e);
        assert_eq!(clay.border, 0x3e3d39);
        assert_eq!(clay.heading, 0xf0ebe0);
        assert_eq!(clay.success, 0x8fb37f);
        assert_eq!(clay.warning, 0xd9b26a);
        assert_eq!(clay.danger, 0xe0786b);
        assert_eq!(clay.selection, 0x4a3a31);
        assert_eq!(clay.info, 0xe39a79);

        let light = parse(EMBEDDED[6], Source::Gentle).unwrap();
        assert_eq!(light.name, "Clay Light");
        assert!(light.solid);
        assert!(light.light);
        assert_eq!(light.bg, 0xf6f3ec);
        assert_eq!(light.fg, 0x2b2a27);
        assert_eq!(light.muted, 0x6b675f);
        assert_eq!(light.faint, 0x9a958b);
        assert_eq!(light.accent, 0xa95334);
        assert_eq!(light.accent_active, 0x9c4a2e);
        assert_eq!(light.raised, 0xece7dc);
        assert_eq!(light.border, 0xdcd5c7);
        assert_eq!(light.heading, 0x23221f);
        assert_eq!(light.success, 0x4f7a43);
        assert_eq!(light.warning, 0x94661a);
        assert_eq!(light.danger, 0xb0413a);
        assert_eq!(light.selection, 0xefd9cc);
        assert_eq!(light.info, 0x9c4a2e);

        // Both show under "Gentle Shell" exactly once, under their own names.
        let catalog: Vec<Theme> = catalog(embedded_gentle(), Vec::new(), builtin_themes());
        for name in ["Clay", "Clay Light"] {
            assert_eq!(
                catalog.iter().filter(|t| t.name == name).count(),
                1,
                "{name} should appear once"
            );
        }
        assert_eq!(
            parse(EMBEDDED[5], Source::Gentle).unwrap().ansi,
            gentle_ansi("Clay").unwrap()
        );
        assert_eq!(
            parse(EMBEDDED[6], Source::Gentle).unwrap().ansi,
            gentle_ansi("Clay Light").unwrap()
        );
    }

    #[test]
    fn parses_indices_hex_and_ansi_vars() {
        let text = r##"{
            "name": "Mine",
            "vars": { "base": "#ffffff", "red": "#aa0000", "brightRed": 196, "ink": "base" },
            "colors": { "text": 16, "accent": "#0af", "muted": "", "error": "red" },
            "export": { "pageBg": "ink" }
        }"##;
        let theme = parse(text, Source::Pi).unwrap();
        assert!(theme.light);
        assert_eq!(theme.bg, 0xffffff);
        assert_eq!(theme.fg, 0x000000);
        assert_eq!(theme.accent, 0x00aaff);
        assert_eq!(theme.danger, 0xaa0000);
        assert_eq!(theme.ansi[1], 0xaa0000);
        assert_eq!(theme.ansi[9], 0xff0000);
        assert!(parse("{\"vars\":{}}", Source::Pi).is_none());
        assert!(parse("not json", Source::Pi).is_none());
    }

    #[test]
    fn default_selection_precedence() {
        let catalog: Vec<Theme> = catalog(embedded_gentle(), Vec::new(), builtin_themes());
        let at = |name: &str| catalog.iter().position(|t| t.name == name).unwrap();
        assert_eq!(
            pick_default(&catalog, Some("Nord"), Some("Dracula")),
            at("Nord")
        );
        assert_eq!(pick_default(&catalog, None, Some("dracula")), at("Dracula"));
        assert_eq!(pick_default(&catalog, None, None), at("Gentleman-Cute"));
    }

    #[test]
    fn unknown_names_fall_back() {
        let catalog: Vec<Theme> = catalog(embedded_gentle(), Vec::new(), builtin_themes());
        let at = |name: &str| catalog.iter().position(|t| t.name == name).unwrap();
        assert_eq!(
            pick_default(&catalog, Some("Gone"), Some("Dracula")),
            at("Dracula")
        );
        assert_eq!(
            pick_default(&catalog, Some("Gone"), Some("dark")),
            at("Gentleman-Cute")
        );
    }

    #[test]
    fn catalog_merges_without_duplicates() {
        let mut installed = parse(EMBEDDED[0], Source::Gentle).unwrap();
        installed.accent = 0x123456;
        let mut user = from_scheme(&SCHEMES[0]);
        user.source = Source::Pi;
        user.name = "dracula".into();
        let catalog = catalog(
            embedded_gentle(),
            vec![installed],
            vec![user].into_iter().chain(builtin_themes()).collect(),
        );
        assert_eq!(catalog[0].accent, 0x123456);
        assert_eq!(
            catalog
                .iter()
                .filter(|t| same_name(&t.name, "Dracula"))
                .count(),
            1
        );
        assert_eq!(
            catalog
                .iter()
                .find(|t| same_name(&t.name, "Dracula"))
                .unwrap()
                .source,
            Source::Pi
        );
        // OLED Black, 17 dark + 2 light, minus the Dracula the user's file shadows.
        assert_eq!(
            catalog
                .iter()
                .filter(|t| t.source == Source::Builtin)
                .count(),
            19
        );
        assert!(catalog.iter().filter(|t| t.light).count() >= 2);
    }

    #[test]
    fn mix_blends_channels() {
        assert_eq!(mix(0x000000, 0xffffff, 0.5), 0x808080);
        assert_eq!(mix(0x102030, 0x102030, 0.7), 0x102030);
        assert_eq!(mix(0xff0000, 0x0000ff, 0.0), 0xff0000);
    }

    #[test]
    fn theme_files_and_the_settings_choice() {
        assert!(is_theme_file(Path::new("a.json"), Source::Pi));
        assert!(!is_theme_file(Path::new("a.gentletheme"), Source::Pi));
        assert!(is_theme_file(Path::new("a.gentletheme"), Source::App));
        assert!(!is_theme_file(Path::new("a.txt"), Source::App));
        assert!(!is_theme_file(Path::new("noext"), Source::App));

        let settings = serde_json::json!({"theme": "  Nord  "});
        assert_eq!(chosen_name(&settings).as_deref(), Some("Nord"));
        assert_eq!(chosen_name(&serde_json::json!({"theme": "  "})), None);
        assert_eq!(chosen_name(&serde_json::json!({"theme": 7})), None);
        assert_eq!(chosen_name(&serde_json::json!({})), None);
    }

    /// The background hook runs only for app themes, with the theme's own
    /// color resolver and the file's folder.
    #[test]
    fn the_background_hook_reads_app_themes_only() {
        let text = r##"{
            "name": "Petals",
            "vars": {"pink": "#ffc9dd"},
            "background": {"sky": ["pink", 7]}
        }"##;
        let file = Path::new("/themes/petals.json");
        let seen = std::cell::Cell::new(false);
        let theme: Theme<Vec<u32>> =
            parse_pi_theme(text, Source::App, Some(file), |value, dir, resolve| {
                seen.set(true);
                assert_eq!(dir, Some(Path::new("/themes")));
                let sky = value.get("background")?.get("sky")?.as_array()?;
                Some(sky.iter().filter_map(resolve).collect())
            })
            .unwrap();
        assert!(seen.get());
        assert_eq!(theme.background, Some(vec![0xffc9dd, xterm256(7)]));

        // The same file in Pi's folder: the hook never runs.
        let pi: Theme<Vec<u32>> = parse_pi_theme(text, Source::Pi, Some(file), |_, _, _| {
            panic!("Pi themes have no backdrop")
        })
        .unwrap();
        assert_eq!(pi.background, None);
    }
}
